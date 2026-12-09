//! Parsing and validating Tiled `objectgroup` layers (`npcs`, `warps`, `treasure_chests`,
//! `interaction_areas`) back into typed PSIV map records.

use std::collections::{BTreeMap, BTreeSet};

use crate::field_objects::field_object_symbol;
use crate::ids::MapId;
use crate::map::{
    COLLISION_CELL_PIXELS, Cell, CellRect, ContentsType, InteractionArea, InteractionFlagType,
    InteractionSource, MapRecord, MapRef, Npc, RangeRef, SpriteRef, TransitionTable, Treasure,
    Warp, WarpSource,
};

use super::{
    TiledError, TiledLayer, TiledObject, TiledProperty, get_bool_prop, get_str_prop, get_u8_prop,
    get_u16_prop, get_u32_prop, parse_exact_json_int, parse_exact_json_u32, parse_sprite_facing,
    resolve_facing,
};

const NPC_TYPE1_OBJECT_ID: u16 = 56;
const NPC_TYPE2_OBJECT_ID: u16 = 60;

fn check_zero_rotation(obj: &TiledObject, layer: &str, label: &str) -> Result<(), TiledError> {
    let rot = parse_exact_json_int(&obj.rotation, "rotation")
        .map_err(|detail| TiledError::object(layer, label, detail))?;
    if rot != 0 {
        return Err(TiledError::object(
            layer,
            label,
            format!("non-zero rotation {rot} is not supported"),
        ));
    }
    Ok(())
}

fn parse_sprite_props(
    props: &[TiledProperty],
    layer: &str,
    label: &str,
) -> Result<Option<SpriteRef>, TiledError> {
    let sheet = get_str_prop(props, "sprite_sheet", label)
        .map_err(|d| TiledError::object(layer, label, d))?;
    let sheets = get_str_prop(props, "sprite_sheets", label)
        .map_err(|d| TiledError::object(layer, label, d))?;
    let facing_raw = get_str_prop(props, "sprite_facing", label)
        .map_err(|d| TiledError::object(layer, label, d))?;
    let idle = get_str_prop(props, "sprite_idle_sequence", label)
        .map_err(|d| TiledError::object(layer, label, d))?;
    let walk = get_str_prop(props, "sprite_walk_sequence", label)
        .map_err(|d| TiledError::object(layer, label, d))?;

    if sheet.is_none()
        && sheets.is_none()
        && facing_raw.is_none()
        && idle.is_none()
        && walk.is_none()
    {
        return Ok(None);
    }

    let sheet =
        sheet.ok_or_else(|| TiledError::object(layer, label, "missing `sprite_sheet` property"))?;
    let sheets = sheets.unwrap_or_else(|| "sprites/npcs.json".to_owned());
    let facing = match facing_raw {
        Some(raw) => Some(
            parse_sprite_facing(&raw, label).map_err(|d| TiledError::object(layer, label, d))?,
        ),
        None => None,
    };
    let idle_sequence = idle.unwrap_or_else(|| "idle_down".to_owned());
    let walk_sequence = walk.unwrap_or_else(|| "walk_down".to_owned());

    Ok(Some(SpriteRef {
        sheet,
        sheets,
        facing,
        idle_sequence,
        walk_sequence,
    }))
}

pub(super) fn parse_npcs_layer(
    layer: &TiledLayer,
    base: &MapRecord,
) -> Result<Vec<Npc>, TiledError> {
    let base_by_index: BTreeMap<u32, &Npc> = base.npcs.iter().map(|n| (n.index, n)).collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(layer.objects.len());

    for (pos, obj) in layer.objects.iter().enumerate() {
        let label = if obj.name.is_empty() {
            format!("object#{}", obj.id)
        } else {
            obj.name.clone()
        };
        check_zero_rotation(obj, "npcs", &label)?;

        let index = get_u32_prop(&obj.properties, "index", &label)
            .map_err(|d| TiledError::object("npcs", &label, d))?
            .unwrap_or(pos as u32);
        if !seen.insert(index) {
            return Err(TiledError::object(
                "npcs",
                &label,
                format!("duplicate npc index {index}"),
            ));
        }

        let x_pixels =
            parse_exact_json_u32(&obj.x, "x").map_err(|d| TiledError::object("npcs", &label, d))?;
        let y_pixels =
            parse_exact_json_u32(&obj.y, "y").map_err(|d| TiledError::object("npcs", &label, d))?;
        let x_cell = x_pixels / COLLISION_CELL_PIXELS;
        let y_cell = (y_pixels / COLLISION_CELL_PIXELS) + 1;

        if x_pixels >= base.dimensions.width_pixels || y_pixels >= base.dimensions.height_pixels {
            return Err(TiledError::object(
                "npcs",
                &label,
                format!(
                    "pixel ({x_pixels}, {y_pixels}) is outside {}x{}px map",
                    base.dimensions.width_pixels, base.dimensions.height_pixels
                ),
            ));
        }
        if x_cell >= base.dimensions.width_cells || y_cell >= base.dimensions.height_cells {
            return Err(TiledError::object(
                "npcs",
                &label,
                format!(
                    "standing cell ({x_cell}, {y_cell}) from y_pixels={y_pixels} (+1 standing shift) is outside {}x{} map",
                    base.dimensions.width_cells, base.dimensions.height_cells
                ),
            ));
        }

        let base_npc = base_by_index.get(&index).copied();
        let raw_object_id = get_u16_prop(&obj.properties, "object_id", &label)
            .map_err(|d| TiledError::object("npcs", &label, d))?;
        let wander = get_bool_prop(&obj.properties, "wander", &label)
            .map_err(|d| TiledError::object("npcs", &label, d))?;

        let mut object_id = raw_object_id.unwrap_or_else(|| {
            if wander == Some(true) {
                NPC_TYPE2_OBJECT_ID
            } else {
                base_npc.map_or(NPC_TYPE1_OBJECT_ID, |n| n.object_id)
            }
        });
        // If a creator toggled `wander` on a standard NPC without changing `object_id`, map it cleanly.
        if let Some(wants_wander) = wander {
            let base_id_unchanged = base_npc.is_some_and(|n| n.object_id == object_id);
            if base_id_unchanged || raw_object_id.is_none() {
                if wants_wander && object_id == NPC_TYPE1_OBJECT_ID {
                    object_id = NPC_TYPE2_OBJECT_ID;
                } else if !wants_wander && object_id == NPC_TYPE2_OBJECT_ID {
                    object_id = NPC_TYPE1_OBJECT_ID;
                }
            }
        }
        let Some(canonical_sym) = field_object_symbol(object_id) else {
            return Err(TiledError::object(
                "npcs",
                &label,
                format!("unknown field object_id {object_id} (not in FieldObjectsJmpTbl)"),
            ));
        };

        let explicit_symbol = get_str_prop(&obj.properties, "symbol", &label)
            .map_err(|d| TiledError::object("npcs", &label, d))?;
        let symbol = match base_npc {
            Some(bn) if bn.object_id != object_id && explicit_symbol == bn.symbol => {
                Some(canonical_sym.to_owned())
            }
            _ => explicit_symbol.or_else(|| Some(canonical_sym.to_owned())),
        };

        let dialogue_id = get_u16_prop(&obj.properties, "dialogue_id", &label)
            .map_err(|d| TiledError::object("npcs", &label, d))?
            .unwrap_or_else(|| base_npc.map_or(0, |n| n.dialogue_id));

        let facing_str = get_str_prop(&obj.properties, "facing", &label)
            .map_err(|d| TiledError::object("npcs", &label, d))?;
        let facing_id = get_u8_prop(&obj.properties, "facing_id", &label)
            .map_err(|d| TiledError::object("npcs", &label, d))?;
        let facing = resolve_facing(
            facing_str.as_deref(),
            facing_id,
            base_npc.map(|n| &n.facing),
            &label,
        )
        .map_err(|d| TiledError::object("npcs", &label, d))?;

        let record_offset = get_str_prop(&obj.properties, "record_offset", &label)
            .map_err(|d| TiledError::object("npcs", &label, d))?
            .unwrap_or_else(|| {
                base_npc.map_or_else(|| "0x000000".to_owned(), |n| n.record_offset.clone())
            });
        let art_tile = get_u32_prop(&obj.properties, "art_tile", &label)
            .map_err(|d| TiledError::object("npcs", &label, d))?
            .unwrap_or_else(|| base_npc.map_or(0, |n| n.art_tile));
        let interactable = get_bool_prop(&obj.properties, "interactable", &label)
            .map_err(|d| TiledError::object("npcs", &label, d))?
            .unwrap_or_else(|| base_npc.is_none_or(|n| n.interactable));
        let camera_bypass = get_bool_prop(&obj.properties, "camera_bypass", &label)
            .map_err(|d| TiledError::object("npcs", &label, d))?
            .unwrap_or_else(|| base_npc.is_some_and(|n| n.camera_bypass));
        let sprite = parse_sprite_props(&obj.properties, "npcs", &label)?;
        let sprite_reason = get_str_prop(&obj.properties, "sprite_reason", &label)
            .map_err(|d| TiledError::object("npcs", &label, d))?;
        let on_talk_event = get_u16_prop(&obj.properties, "on_talk_event", &label)
            .map_err(|d| TiledError::object("npcs", &label, d))?
            .or_else(|| base_npc.and_then(|n| n.on_talk_event));

        out.push(Npc {
            index,
            record_offset,
            object_id,
            symbol,
            x_pixels,
            y_pixels,
            x_cell,
            y_cell,
            facing,
            dialogue_id,
            on_talk_event,
            sprite,
            sprite_reason,
            art_tile,
            interactable,
            camera_bypass,
        });
    }
    Ok(out)
}

fn parse_cell_rect(
    obj: &TiledObject,
    layer: &str,
    label: &str,
    width_cells: u32,
    height_cells: u32,
) -> Result<CellRect, TiledError> {
    let x = parse_exact_json_u32(&obj.x, "x").map_err(|d| TiledError::object(layer, label, d))?;
    let y = parse_exact_json_u32(&obj.y, "y").map_err(|d| TiledError::object(layer, label, d))?;
    let w = parse_exact_json_u32(&obj.width, "width")
        .map_err(|d| TiledError::object(layer, label, d))?;
    let h = parse_exact_json_u32(&obj.height, "height")
        .map_err(|d| TiledError::object(layer, label, d))?;

    let cell = COLLISION_CELL_PIXELS;
    if x % cell != 0 || y % cell != 0 || w % cell != 0 || h % cell != 0 {
        return Err(TiledError::object(
            layer,
            label,
            format!("rect ({x}, {y}, {w}x{h}px) must be aligned to {cell}px collision cells"),
        ));
    }
    if w == 0 || h == 0 {
        return Err(TiledError::object(
            layer,
            label,
            "rect width and height must be >= 16px (use has_rect=false for rect-less records)",
        ));
    }
    let rect = CellRect {
        x: x / cell,
        y: y / cell,
        width: w / cell,
        height: h / cell,
    };
    let end = rect.end();
    if end.x > width_cells || end.y > height_cells {
        return Err(TiledError::object(
            layer,
            label,
            format!(
                "rect cells {}..{} x {}..{} exceed {}x{} map",
                rect.x, end.x, rect.y, end.y, width_cells, height_cells
            ),
        ));
    }
    Ok(rect)
}

pub(super) fn parse_warps_layer(
    layer: &TiledLayer,
    base: &MapRecord,
) -> Result<Vec<Warp>, TiledError> {
    let base_by_index: BTreeMap<u32, &Warp> = base.warps.iter().map(|w| (w.index, w)).collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(layer.objects.len());

    for (pos, obj) in layer.objects.iter().enumerate() {
        let label = if obj.name.is_empty() {
            format!("object#{}", obj.id)
        } else {
            obj.name.clone()
        };
        check_zero_rotation(obj, "warps", &label)?;

        let index = get_u32_prop(&obj.properties, "index", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?
            .unwrap_or(pos as u32);
        if !seen.insert(index) {
            return Err(TiledError::object(
                "warps",
                &label,
                format!("duplicate warp index {index}"),
            ));
        }

        let base_warp = base_by_index.get(&index).copied();
        let has_rect = get_bool_prop(&obj.properties, "has_rect", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?
            .unwrap_or(!obj.point);

        let rect = if has_rect {
            Some(parse_cell_rect(
                obj,
                "warps",
                &label,
                base.dimensions.width_cells,
                base.dimensions.height_cells,
            )?)
        } else {
            None
        };

        let table_raw = get_u8_prop(&obj.properties, "table", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?
            .unwrap_or_else(|| base_warp.map_or(2, |w| u8::from(w.table)));
        let table = TransitionTable::try_from(table_raw)
            .map_err(|d| TiledError::object("warps", &label, d))?;

        let trigger = get_str_prop(&obj.properties, "trigger", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?
            .unwrap_or_else(|| match table {
                TransitionTable::Normal => "any_walkable_tile".to_owned(),
                TransitionTable::MapChange => "map_change_tile".to_owned(),
            });
        let record_offset = get_str_prop(&obj.properties, "record_offset", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?
            .unwrap_or_else(|| {
                base_warp.map_or_else(|| "0x000000".to_owned(), |w| w.record_offset.clone())
            });
        let range = RangeRef {
            id: get_u8_prop(&obj.properties, "range_id", &label)
                .map_err(|d| TiledError::object("warps", &label, d))?
                .unwrap_or_else(|| base_warp.map_or(3, |w| w.range.id)),
            name: get_str_prop(&obj.properties, "range_name", &label)
                .map_err(|d| TiledError::object("warps", &label, d))?
                .unwrap_or_else(|| {
                    base_warp.map_or_else(|| "XYExact".to_owned(), |w| w.range.name.clone())
                }),
        };

        let prop_sx_cell = get_u32_prop(&obj.properties, "source_x_cell", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?;
        let prop_sy_cell = get_u32_prop(&obj.properties, "source_y_cell", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?;
        let prop_sx_byte = get_u32_prop(&obj.properties, "source_x_byte", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?;
        let prop_sy_byte = get_u32_prop(&obj.properties, "source_y_byte", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?;

        let source = resolve_warp_source(
            rect,
            base_warp,
            prop_sx_cell,
            prop_sy_cell,
            prop_sx_byte,
            prop_sy_byte,
        );

        let target_map_id = get_u16_prop(&obj.properties, "target_map_id", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?
            .or_else(|| base_warp.map(|w| w.target.id.0))
            .ok_or_else(|| {
                TiledError::object("warps", &label, "missing required `target_map_id` property")
            })?;
        let target_map_symbol = get_str_prop(&obj.properties, "target_map_symbol", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?;
        let dest_x_cell = get_u32_prop(&obj.properties, "dest_x_cell", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?
            .or_else(|| base_warp.map(|w| w.destination.x_cell))
            .ok_or_else(|| {
                TiledError::object("warps", &label, "missing required `dest_x_cell` property")
            })?;
        let dest_y_cell = get_u32_prop(&obj.properties, "dest_y_cell", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?
            .or_else(|| base_warp.map(|w| w.destination.y_cell))
            .ok_or_else(|| {
                TiledError::object("warps", &label, "missing required `dest_y_cell` property")
            })?;

        let facing_str = get_str_prop(&obj.properties, "facing", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?;
        let facing_id = get_u8_prop(&obj.properties, "facing_id", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?;
        let facing = resolve_facing(
            facing_str.as_deref(),
            facing_id,
            base_warp.map(|w| &w.facing),
            &label,
        )
        .map_err(|d| TiledError::object("warps", &label, d))?;

        let character_alignment = get_u8_prop(&obj.properties, "character_alignment", &label)
            .map_err(|d| TiledError::object("warps", &label, d))?
            .unwrap_or_else(|| base_warp.map_or(0, |w| w.character_alignment));

        out.push(Warp {
            index,
            table,
            trigger,
            record_offset,
            range,
            source,
            rect,
            target: MapRef {
                id: MapId(target_map_id),
                symbol: target_map_symbol,
            },
            destination: Cell {
                x_cell: dest_x_cell,
                y_cell: dest_y_cell,
            },
            facing,
            character_alignment,
        });
    }
    Ok(out)
}

fn resolve_warp_source(
    rect: Option<CellRect>,
    base_warp: Option<&Warp>,
    prop_sx_cell: Option<u32>,
    prop_sy_cell: Option<u32>,
    prop_sx_byte: Option<u32>,
    prop_sy_byte: Option<u32>,
) -> WarpSource {
    if let Some(r) = rect {
        let rect_moved = base_warp.is_none_or(|bw| bw.rect != Some(r));
        let props_unchanged = base_warp.is_some_and(|bw| {
            prop_sx_cell == Some(bw.source.x_cell)
                && prop_sy_cell == Some(bw.source.y_cell)
                && prop_sx_byte == Some(bw.source.x_byte)
                && prop_sy_byte == Some(bw.source.y_byte)
        });
        if rect_moved && (props_unchanged || prop_sx_cell.is_none() || prop_sy_cell.is_none()) {
            return WarpSource {
                x_byte: r.x,
                y_byte: r.y.saturating_sub(1),
                x_cell: r.x,
                y_cell: r.y,
            };
        }
    }
    let fallback_x = rect.map_or(0, |r| r.x);
    let fallback_y = rect.map_or(1, |r| r.y);
    let x_cell = prop_sx_cell.unwrap_or(fallback_x);
    let y_cell = prop_sy_cell.unwrap_or(fallback_y);
    WarpSource {
        x_byte: prop_sx_byte.unwrap_or(x_cell),
        y_byte: prop_sy_byte.unwrap_or_else(|| y_cell.saturating_sub(1)),
        x_cell,
        y_cell,
    }
}

pub(super) fn parse_treasures_layer(
    layer: &TiledLayer,
    base: &MapRecord,
) -> Result<Vec<Treasure>, TiledError> {
    let base_by_index: BTreeMap<u32, &Treasure> =
        base.treasure_chests.iter().map(|t| (t.index, t)).collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(layer.objects.len());

    for (pos, obj) in layer.objects.iter().enumerate() {
        let label = if obj.name.is_empty() {
            format!("object#{}", obj.id)
        } else {
            obj.name.clone()
        };
        check_zero_rotation(obj, "treasure_chests", &label)?;

        let index = get_u32_prop(&obj.properties, "index", &label)
            .map_err(|d| TiledError::object("treasure_chests", &label, d))?
            .unwrap_or(pos as u32);
        if !seen.insert(index) {
            return Err(TiledError::object(
                "treasure_chests",
                &label,
                format!("duplicate treasure chest index {index}"),
            ));
        }

        let x_pixels = parse_exact_json_u32(&obj.x, "x")
            .map_err(|d| TiledError::object("treasure_chests", &label, d))?;
        let y_pixels = parse_exact_json_u32(&obj.y, "y")
            .map_err(|d| TiledError::object("treasure_chests", &label, d))?;
        let cell = COLLISION_CELL_PIXELS;
        if x_pixels % cell != 0 || y_pixels % cell != 0 {
            return Err(TiledError::object(
                "treasure_chests",
                &label,
                format!(
                    "chest position ({x_pixels}, {y_pixels}) must be aligned to {cell}px cells"
                ),
            ));
        }
        let x_cell = x_pixels / cell;
        let y_cell = (y_pixels / cell) + 1;
        if x_pixels >= base.dimensions.width_pixels
            || y_pixels >= base.dimensions.height_pixels
            || x_cell >= base.dimensions.width_cells
            || y_cell >= base.dimensions.height_cells
        {
            return Err(TiledError::object(
                "treasure_chests",
                &label,
                format!(
                    "chest at ({x_pixels}, {y_pixels}) -> cell ({x_cell}, {y_cell}) is outside {}x{} map",
                    base.dimensions.width_cells, base.dimensions.height_cells
                ),
            ));
        }

        let base_chest = base_by_index.get(&index).copied();
        let record_offset = get_str_prop(&obj.properties, "record_offset", &label)
            .map_err(|d| TiledError::object("treasure_chests", &label, d))?
            .unwrap_or_else(|| {
                base_chest.map_or_else(|| "0x000000".to_owned(), |c| c.record_offset.clone())
            });
        let white_chest = get_bool_prop(&obj.properties, "white_chest", &label)
            .map_err(|d| TiledError::object("treasure_chests", &label, d))?
            .unwrap_or_else(|| base_chest.is_some_and(|c| c.white_chest));
        let object_symbol = get_str_prop(&obj.properties, "object_symbol", &label)
            .map_err(|d| TiledError::object("treasure_chests", &label, d))?
            .or_else(|| Some("TreasureChest".to_owned()));
        let sprite = parse_sprite_props(&obj.properties, "treasure_chests", &label)?;

        let contents_raw = get_str_prop(&obj.properties, "contents_type", &label)
            .map_err(|d| TiledError::object("treasure_chests", &label, d))?;
        let contents_type = match contents_raw.as_deref() {
            Some("item") => ContentsType::Item,
            Some("meseta") => ContentsType::Meseta,
            Some(other) => {
                return Err(TiledError::object(
                    "treasure_chests",
                    &label,
                    format!("invalid contents_type `{other}` (expected `item` or `meseta`)"),
                ));
            }
            None => base_chest.map_or(ContentsType::Item, |c| c.contents_type),
        };

        let item_id = get_u16_prop(&obj.properties, "item_id", &label)
            .map_err(|d| TiledError::object("treasure_chests", &label, d))?;
        let item_symbol = get_str_prop(&obj.properties, "item_symbol", &label)
            .map_err(|d| TiledError::object("treasure_chests", &label, d))?;
        let meseta = get_u32_prop(&obj.properties, "meseta", &label)
            .map_err(|d| TiledError::object("treasure_chests", &label, d))?;
        let chest_flag = get_u16_prop(&obj.properties, "chest_flag", &label)
            .map_err(|d| TiledError::object("treasure_chests", &label, d))?
            .unwrap_or_else(|| base_chest.map_or(0, |c| c.chest_flag));

        let (item_id, item_symbol, meseta) = match contents_type {
            ContentsType::Item => {
                if item_id.is_none() {
                    return Err(TiledError::object(
                        "treasure_chests",
                        &label,
                        "contents_type `item` requires `item_id`",
                    ));
                }
                if meseta.is_some() {
                    return Err(TiledError::object(
                        "treasure_chests",
                        &label,
                        "contents_type `item` cannot also set `meseta`",
                    ));
                }
                (item_id, item_symbol, None)
            }
            ContentsType::Meseta => {
                if meseta.is_none() {
                    return Err(TiledError::object(
                        "treasure_chests",
                        &label,
                        "contents_type `meseta` requires `meseta`",
                    ));
                }
                if item_id.is_some() {
                    return Err(TiledError::object(
                        "treasure_chests",
                        &label,
                        "contents_type `meseta` cannot also set `item_id`",
                    ));
                }
                (None, None, meseta)
            }
        };

        out.push(Treasure {
            index,
            record_offset,
            x_cell,
            y_cell,
            x_pixels,
            y_pixels,
            white_chest,
            object_symbol,
            sprite,
            contents_type,
            item_id,
            item_symbol,
            meseta,
            chest_flag,
        });
    }
    Ok(out)
}

pub(super) fn parse_interactions_layer(
    layer: &TiledLayer,
    base: &MapRecord,
) -> Result<Vec<InteractionArea>, TiledError> {
    let base_by_index: BTreeMap<u32, &InteractionArea> = base
        .interaction_areas
        .iter()
        .map(|a| (a.index, a))
        .collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(layer.objects.len());

    for (pos, obj) in layer.objects.iter().enumerate() {
        let label = if obj.name.is_empty() {
            format!("object#{}", obj.id)
        } else {
            obj.name.clone()
        };
        check_zero_rotation(obj, "interaction_areas", &label)?;

        let index = get_u32_prop(&obj.properties, "index", &label)
            .map_err(|d| TiledError::object("interaction_areas", &label, d))?
            .unwrap_or(pos as u32);
        if !seen.insert(index) {
            return Err(TiledError::object(
                "interaction_areas",
                &label,
                format!("duplicate interaction area index {index}"),
            ));
        }

        let base_area = base_by_index.get(&index).copied();
        let has_rect = get_bool_prop(&obj.properties, "has_rect", &label)
            .map_err(|d| TiledError::object("interaction_areas", &label, d))?
            .unwrap_or(!obj.point);
        let rect = if has_rect {
            Some(parse_cell_rect(
                obj,
                "interaction_areas",
                &label,
                base.dimensions.width_cells,
                base.dimensions.height_cells,
            )?)
        } else {
            None
        };

        let record_offset = get_str_prop(&obj.properties, "record_offset", &label)
            .map_err(|d| TiledError::object("interaction_areas", &label, d))?
            .unwrap_or_else(|| {
                base_area.map_or_else(|| "0x000000".to_owned(), |a| a.record_offset.clone())
            });
        let range = RangeRef {
            id: get_u8_prop(&obj.properties, "range_id", &label)
                .map_err(|d| TiledError::object("interaction_areas", &label, d))?
                .unwrap_or_else(|| base_area.map_or(3, |a| a.range.id)),
            name: get_str_prop(&obj.properties, "range_name", &label)
                .map_err(|d| TiledError::object("interaction_areas", &label, d))?
                .unwrap_or_else(|| {
                    base_area.map_or_else(|| "XYExact".to_owned(), |a| a.range.name.clone())
                }),
        };

        let fallback_x = rect.map_or(0, |r| r.x);
        let fallback_y = rect.map_or(1, |r| r.y);
        let sx_cell = get_u32_prop(&obj.properties, "source_x_cell", &label)
            .map_err(|d| TiledError::object("interaction_areas", &label, d))?
            .unwrap_or(fallback_x);
        let sy_cell = get_u32_prop(&obj.properties, "source_y_cell", &label)
            .map_err(|d| TiledError::object("interaction_areas", &label, d))?
            .unwrap_or(fallback_y);
        let source = InteractionSource {
            x_byte: get_u32_prop(&obj.properties, "source_x_byte", &label)
                .map_err(|d| TiledError::object("interaction_areas", &label, d))?
                .unwrap_or(sx_cell * 2),
            y_byte: get_u32_prop(&obj.properties, "source_y_byte", &label)
                .map_err(|d| TiledError::object("interaction_areas", &label, d))?
                .unwrap_or_else(|| sy_cell.saturating_sub(1) * 2),
            x_cell: sx_cell,
            y_cell: sy_cell,
        };
        let flag_type = InteractionFlagType {
            id: get_u8_prop(&obj.properties, "flag_type_id", &label)
                .map_err(|d| TiledError::object("interaction_areas", &label, d))?
                .unwrap_or_else(|| base_area.map_or(0, |a| a.flag_type.id)),
            name: get_str_prop(&obj.properties, "flag_type_name", &label)
                .map_err(|d| TiledError::object("interaction_areas", &label, d))?,
        };
        let flag = get_u8_prop(&obj.properties, "flag", &label)
            .map_err(|d| TiledError::object("interaction_areas", &label, d))?
            .unwrap_or_else(|| base_area.map_or(0, |a| a.flag));
        let interaction_type = get_u8_prop(&obj.properties, "interaction_type", &label)
            .map_err(|d| TiledError::object("interaction_areas", &label, d))?
            .unwrap_or_else(|| base_area.map_or(0, |a| a.interaction_type));
        let parameter = get_u8_prop(&obj.properties, "parameter", &label)
            .map_err(|d| TiledError::object("interaction_areas", &label, d))?
            .unwrap_or_else(|| base_area.map_or(0, |a| a.parameter));
        let event_index = get_u16_prop(&obj.properties, "event_index", &label)
            .map_err(|d| TiledError::object("interaction_areas", &label, d))?;

        out.push(InteractionArea {
            index,
            record_offset,
            range,
            source,
            rect,
            flag_type,
            flag,
            interaction_type,
            parameter,
            event_index,
        });
    }
    Ok(out)
}
