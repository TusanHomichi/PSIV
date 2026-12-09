//! Exporting PSIV [`MapRecord`]s to Tiled `.tmj` 1.10 JSON documents.

use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::collision::CollisionType;
use crate::manifest::Manifest;
use crate::map::{
    COLLISION_CELL_PIXELS, ContentsType, InteractionArea, MapRecord, Npc, SpriteRef, Treasure, Warp,
};

use super::{
    COLLISION_FIRST_GID, COLLISION_TILESET_NAME, TILED_EDITOR_VERSION, TILED_VERSION, TiledError,
    TiledLayer, TiledLayerData, TiledMap, TiledObject, TiledProperty, TiledTileMeta, TiledTileset,
    collision_retail_name, collision_tile_label, direction_name, parse_map_id_selector, prop_bool,
    prop_int, prop_str, sprite_facing_name, stem_from_map_json_path,
};

const NPC_TYPE1_OBJECT_ID: u16 = 56;
const NPC_TYPE2_OBJECT_ID: u16 = 60;

/// Exports one [`MapRecord`] to a Tiled `.tmj` 1.10 [`TiledMap`].
///
/// `pack_stem` is the map filename stem without directory or `.json` suffix
/// (for example `"010_Piata"` or `"010_SandboxTown"`).
pub fn export_map_to_tmj(record: &MapRecord, pack_stem: &str) -> Result<TiledMap, TiledError> {
    let width = record.dimensions.width_cells;
    let height = record.dimensions.height_cells;
    let cell_px = record.dimensions.cell_pixels;
    if width == 0 || height == 0 {
        return Err(TiledError::InvalidHeader(format!(
            "map {} has invalid zero dimensions ({width}x{height})",
            record.label()
        )));
    }
    if cell_px != COLLISION_CELL_PIXELS {
        return Err(TiledError::InvalidHeader(format!(
            "map {} uses cell_pixels={cell_px}, expected {COLLISION_CELL_PIXELS}",
            record.label()
        )));
    }
    if record.collision.grid.width() != width || record.collision.grid.height() != height {
        return Err(TiledError::InvalidCollision(format!(
            "map {} collision grid {}x{} does not match declared {}x{}",
            record.label(),
            record.collision.grid.width(),
            record.collision.grid.height(),
            width,
            height
        )));
    }

    let mut properties = vec![
        prop_int("map_id", i64::from(record.id.0)),
        prop_str("pack_stem", pack_stem),
        prop_int("width_cells", i64::from(width)),
        prop_int("height_cells", i64::from(height)),
    ];
    if let Some(symbol) = &record.symbol {
        properties.insert(1, prop_str("symbol", symbol));
    }

    let tilesets = vec![build_collision_tileset()];
    let mut layers = Vec::new();
    let mut next_layer_id = 1_u32;

    // 1. Backdrop imagelayer (<stem>.png) — references pack render without copying pixels.
    let backdrop_image = image_filename(&record.png, &format!("{pack_stem}.png"));
    layers.push(make_imagelayer(
        &mut next_layer_id,
        "backdrop",
        backdrop_image,
    ));

    // 2. Optional priority-tile overlay imagelayer (<stem>_over.png).
    if let Some(over) = &record.png_over {
        let overlay_image = image_filename(over, &format!("{pack_stem}_over.png"));
        layers.push(make_imagelayer(
            &mut next_layer_id,
            "overlay",
            overlay_image,
        ));
    }

    // 3. 16x16 collision tilelayer (GID 1..=16 -> retail nibble 0..=15).
    let collision_gids: Vec<u32> = record
        .collision
        .grid
        .cells()
        .iter()
        .map(|cell| COLLISION_FIRST_GID + u32::from(cell.code()))
        .collect();
    layers.push(TiledLayer {
        id: next_layer_id,
        name: "collision".to_owned(),
        layer_type: "tilelayer".to_owned(),
        visible: true,
        opacity: Value::from(1_u32),
        x: 0,
        y: 0,
        offsetx: None,
        offsety: None,
        image: None,
        width: Some(width),
        height: Some(height),
        encoding: None,
        compression: None,
        data: Some(TiledLayerData::Array(collision_gids)),
        objects: Vec::new(),
        layers: Vec::new(),
        properties: vec![
            prop_str("psiv_role", "collision"),
            prop_int("plane_byte", i64::from(record.collision.plane_byte)),
        ],
    });
    next_layer_id += 1;

    // 4. Objectgroup layers: warps, npcs, treasure_chests, interaction_areas.
    let mut next_object_id = 1_u32;

    let warp_objs = record
        .warps
        .iter()
        .map(|warp| export_warp(warp, &mut next_object_id))
        .collect();
    layers.push(make_objectgroup(&mut next_layer_id, "warps", warp_objs));

    let npc_objs = record
        .npcs
        .iter()
        .map(|npc| export_npc(npc, &mut next_object_id))
        .collect();
    layers.push(make_objectgroup(&mut next_layer_id, "npcs", npc_objs));

    let chest_objs = record
        .treasure_chests
        .iter()
        .map(|chest| export_treasure(chest, &mut next_object_id))
        .collect();
    layers.push(make_objectgroup(
        &mut next_layer_id,
        "treasure_chests",
        chest_objs,
    ));

    let interaction_objs = record
        .interaction_areas
        .iter()
        .map(|area| export_interaction(area, &mut next_object_id))
        .collect();
    layers.push(make_objectgroup(
        &mut next_layer_id,
        "interaction_areas",
        interaction_objs,
    ));

    Ok(TiledMap {
        map_type: "map".to_owned(),
        version: TILED_VERSION.to_owned(),
        tiledversion: TILED_EDITOR_VERSION.to_owned(),
        orientation: "orthogonal".to_owned(),
        renderorder: "right-down".to_owned(),
        compressionlevel: -1,
        infinite: false,
        width,
        height,
        tilewidth: COLLISION_CELL_PIXELS,
        tileheight: COLLISION_CELL_PIXELS,
        nextlayerid: next_layer_id,
        nextobjectid: next_object_id,
        tilesets,
        layers,
        properties,
    })
}

/// Resolves `map_selector` (hex/decimal map ID, pack stem, `maps/<stem>.json`, or map symbol)
/// against `base_pack/manifest.json` and exports that map to a [`TiledMap`].
///
/// Returns `(tiled_map, pack_stem)`.
pub fn export_pack_map_to_tmj(
    base_pack: &Path,
    map_selector: &str,
) -> Result<(TiledMap, String), TiledError> {
    let manifest_path = base_pack.join("manifest.json");
    let manifest_text =
        fs::read_to_string(&manifest_path).map_err(|e| TiledError::io(&manifest_path, e))?;
    let manifest: Manifest =
        serde_json::from_str(&manifest_text).map_err(|e| TiledError::json("manifest.json", e))?;

    let selector_trimmed = map_selector.trim();
    let selector_stem = stem_from_map_json_path(selector_trimmed);
    let selector_id = parse_map_id_selector(selector_trimmed);

    let entry = manifest
        .maps
        .iter()
        .find(|entry| {
            let entry_stem = stem_from_map_json_path(&entry.json);
            selector_id.is_some_and(|id| entry.id == id)
                || entry_stem.eq_ignore_ascii_case(&selector_stem)
                || entry.json.eq_ignore_ascii_case(selector_trimmed)
                || entry
                    .symbol
                    .as_deref()
                    .is_some_and(|sym| sym.eq_ignore_ascii_case(selector_trimmed))
        })
        .ok_or_else(|| TiledError::MapNotFound(map_selector.to_owned()))?;

    let map_path = base_pack.join(&entry.json);
    let map_text = fs::read_to_string(&map_path).map_err(|e| TiledError::io(&map_path, e))?;
    let record: MapRecord =
        serde_json::from_str(&map_text).map_err(|e| TiledError::json(&entry.json, e))?;
    let pack_stem = stem_from_map_json_path(&entry.json);
    let tiled = export_map_to_tmj(&record, &pack_stem)?;
    Ok((tiled, pack_stem))
}

fn build_collision_tileset() -> TiledTileset {
    let tiles = (0_u8..=15_u8)
        .map(|code| {
            let kind = CollisionType::try_from(code).expect("0..=15 is a valid 4-bit code");
            let label = collision_tile_label(code);
            let retail_name = collision_retail_name(kind);
            TiledTileMeta {
                id: u32::from(code),
                tile_type: Some(label.to_owned()),
                properties: vec![
                    prop_int("code", i64::from(code)),
                    prop_str("label", label),
                    prop_str("retail_name", retail_name),
                    prop_bool("blocks", kind.blocks()),
                ],
            }
        })
        .collect();

    TiledTileset {
        firstgid: COLLISION_FIRST_GID,
        name: COLLISION_TILESET_NAME.to_owned(),
        source: None,
        tilewidth: COLLISION_CELL_PIXELS,
        tileheight: COLLISION_CELL_PIXELS,
        tilecount: 16,
        columns: 16,
        margin: 0,
        spacing: 0,
        tiles,
        properties: vec![prop_str("psiv_role", "collision_tileset")],
    }
}

fn image_filename(pack_rel: &str, fallback: &str) -> String {
    Path::new(pack_rel)
        .file_name()
        .and_then(|s| s.to_str())
        .map_or_else(|| fallback.to_owned(), str::to_owned)
}

fn make_imagelayer(next_layer_id: &mut u32, name: &str, image: String) -> TiledLayer {
    let id = *next_layer_id;
    *next_layer_id += 1;
    TiledLayer {
        id,
        name: name.to_owned(),
        layer_type: "imagelayer".to_owned(),
        visible: true,
        opacity: Value::from(1_u32),
        x: 0,
        y: 0,
        offsetx: None,
        offsety: None,
        image: Some(image),
        width: None,
        height: None,
        encoding: None,
        compression: None,
        data: None,
        objects: Vec::new(),
        layers: Vec::new(),
        properties: vec![prop_str("psiv_role", name)],
    }
}

fn make_objectgroup(next_layer_id: &mut u32, name: &str, objects: Vec<TiledObject>) -> TiledLayer {
    let id = *next_layer_id;
    *next_layer_id += 1;
    TiledLayer {
        id,
        name: name.to_owned(),
        layer_type: "objectgroup".to_owned(),
        visible: true,
        opacity: Value::from(1_u32),
        x: 0,
        y: 0,
        offsetx: None,
        offsety: None,
        image: None,
        width: None,
        height: None,
        encoding: None,
        compression: None,
        data: None,
        objects,
        layers: Vec::new(),
        properties: vec![prop_str("psiv_role", name)],
    }
}

fn push_sprite_props(props: &mut Vec<TiledProperty>, sprite: &SpriteRef) {
    props.push(prop_str("sprite_sheet", &sprite.sheet));
    props.push(prop_str("sprite_sheets", &sprite.sheets));
    if let Some(facing) = sprite.facing {
        props.push(prop_str("sprite_facing", sprite_facing_name(facing)));
    }
    props.push(prop_str("sprite_idle_sequence", &sprite.idle_sequence));
    props.push(prop_str("sprite_walk_sequence", &sprite.walk_sequence));
}

fn export_warp(warp: &Warp, next_object_id: &mut u32) -> TiledObject {
    let id = *next_object_id;
    *next_object_id += 1;
    let cell = COLLISION_CELL_PIXELS;

    let (x, y, width, height, point, has_rect) = match warp.rect {
        Some(rect) => (
            rect.x * cell,
            rect.y * cell,
            rect.width * cell,
            rect.height * cell,
            false,
            true,
        ),
        None => (
            warp.source.x_cell * cell,
            warp.source.y_cell * cell,
            0,
            0,
            true,
            false,
        ),
    };

    let mut props = vec![
        prop_int("index", i64::from(warp.index)),
        prop_int("table", i64::from(u8::from(warp.table))),
        prop_str("trigger", &warp.trigger),
        prop_str("record_offset", &warp.record_offset),
        prop_int("range_id", i64::from(warp.range.id)),
        prop_str("range_name", &warp.range.name),
        prop_int("source_x_byte", i64::from(warp.source.x_byte)),
        prop_int("source_y_byte", i64::from(warp.source.y_byte)),
        prop_int("source_x_cell", i64::from(warp.source.x_cell)),
        prop_int("source_y_cell", i64::from(warp.source.y_cell)),
        prop_int("target_map_id", i64::from(warp.target.id.0)),
        prop_int("dest_x_cell", i64::from(warp.destination.x_cell)),
        prop_int("dest_y_cell", i64::from(warp.destination.y_cell)),
        prop_int("facing_id", i64::from(warp.facing.id)),
        prop_int("character_alignment", i64::from(warp.character_alignment)),
    ];
    if let Some(sym) = &warp.target.symbol {
        props.push(prop_str("target_map_symbol", sym));
    }
    if let Some(dir) = warp.facing.name {
        props.push(prop_str("facing", direction_name(dir)));
    }
    if !has_rect {
        props.push(prop_bool("has_rect", false));
    }

    TiledObject {
        id,
        name: format!("warp_{}_{}", warp.index, warp.target.label()),
        object_type: "warp".to_owned(),
        x: Value::from(x),
        y: Value::from(y),
        width: Value::from(width),
        height: Value::from(height),
        rotation: Value::from(0_u32),
        point,
        visible: true,
        properties: props,
    }
}

fn export_npc(npc: &Npc, next_object_id: &mut u32) -> TiledObject {
    let id = *next_object_id;
    *next_object_id += 1;

    let mut props = vec![
        prop_int("index", i64::from(npc.index)),
        prop_int("object_id", i64::from(npc.object_id)),
        prop_int("dialogue_id", i64::from(npc.dialogue_id)),
        prop_int("facing_id", i64::from(npc.facing.id)),
        prop_int("x_cell", i64::from(npc.x_cell)),
        prop_int("y_cell", i64::from(npc.y_cell)),
        prop_int("art_tile", i64::from(npc.art_tile)),
        prop_str("record_offset", &npc.record_offset),
        prop_bool("interactable", npc.interactable),
        prop_bool("camera_bypass", npc.camera_bypass),
    ];
    if let Some(sym) = &npc.symbol {
        props.push(prop_str("symbol", sym));
    }
    if let Some(dir) = npc.facing.name {
        props.push(prop_str("facing", direction_name(dir)));
    }
    if matches!(npc.object_id, NPC_TYPE1_OBJECT_ID | NPC_TYPE2_OBJECT_ID) {
        props.push(prop_bool("wander", npc.object_id == NPC_TYPE2_OBJECT_ID));
    }
    if let Some(sprite) = &npc.sprite {
        push_sprite_props(&mut props, sprite);
    }
    if let Some(reason) = &npc.sprite_reason {
        props.push(prop_str("sprite_reason", reason));
    }
    if let Some(event) = npc.on_talk_event {
        props.push(prop_int("on_talk_event", i64::from(event)));
    }

    let label = npc.symbol.as_deref().map_or_else(
        || format!("npc_{}", npc.index),
        |sym| format!("npc_{}_{sym}", npc.index),
    );

    TiledObject {
        id,
        name: label,
        object_type: "npc".to_owned(),
        x: Value::from(npc.x_pixels),
        y: Value::from(npc.y_pixels),
        width: Value::from(0_u32),
        height: Value::from(0_u32),
        rotation: Value::from(0_u32),
        point: true,
        visible: true,
        properties: props,
    }
}

fn export_treasure(chest: &Treasure, next_object_id: &mut u32) -> TiledObject {
    let id = *next_object_id;
    *next_object_id += 1;

    let contents_name = match chest.contents_type {
        ContentsType::Item => "item",
        ContentsType::Meseta => "meseta",
    };

    let mut props = vec![
        prop_int("index", i64::from(chest.index)),
        prop_str("record_offset", &chest.record_offset),
        prop_int("x_cell", i64::from(chest.x_cell)),
        prop_int("y_cell", i64::from(chest.y_cell)),
        prop_bool("white_chest", chest.white_chest),
        prop_str("contents_type", contents_name),
        prop_int("chest_flag", i64::from(chest.chest_flag)),
    ];
    if let Some(sym) = &chest.object_symbol {
        props.push(prop_str("object_symbol", sym));
    }
    if let Some(item_id) = chest.item_id {
        props.push(prop_int("item_id", i64::from(item_id)));
    }
    if let Some(item_sym) = &chest.item_symbol {
        props.push(prop_str("item_symbol", item_sym));
    }
    if let Some(meseta) = chest.meseta {
        props.push(prop_int("meseta", i64::from(meseta)));
    }
    if let Some(sprite) = &chest.sprite {
        push_sprite_props(&mut props, sprite);
    }

    TiledObject {
        id,
        name: format!("chest_{}", chest.index),
        object_type: "treasure_chest".to_owned(),
        x: Value::from(chest.x_pixels),
        y: Value::from(chest.y_pixels),
        width: Value::from(COLLISION_CELL_PIXELS),
        height: Value::from(COLLISION_CELL_PIXELS),
        rotation: Value::from(0_u32),
        point: false,
        visible: true,
        properties: props,
    }
}

fn export_interaction(area: &InteractionArea, next_object_id: &mut u32) -> TiledObject {
    let id = *next_object_id;
    *next_object_id += 1;
    let cell = COLLISION_CELL_PIXELS;

    let (x, y, width, height, point, has_rect) = match area.rect {
        Some(rect) => (
            rect.x * cell,
            rect.y * cell,
            rect.width * cell,
            rect.height * cell,
            false,
            true,
        ),
        None => (
            area.source.x_cell * cell,
            area.source.y_cell * cell,
            0,
            0,
            true,
            false,
        ),
    };

    let mut props = vec![
        prop_int("index", i64::from(area.index)),
        prop_str("record_offset", &area.record_offset),
        prop_int("range_id", i64::from(area.range.id)),
        prop_str("range_name", &area.range.name),
        prop_int("source_x_byte", i64::from(area.source.x_byte)),
        prop_int("source_y_byte", i64::from(area.source.y_byte)),
        prop_int("source_x_cell", i64::from(area.source.x_cell)),
        prop_int("source_y_cell", i64::from(area.source.y_cell)),
        prop_int("flag_type_id", i64::from(area.flag_type.id)),
        prop_int("flag", i64::from(area.flag)),
        prop_int("interaction_type", i64::from(area.interaction_type)),
        prop_int("parameter", i64::from(area.parameter)),
    ];
    if let Some(name) = &area.flag_type.name {
        props.push(prop_str("flag_type_name", name));
    }
    if let Some(ev) = area.event_index {
        props.push(prop_int("event_index", i64::from(ev)));
    }
    if !has_rect {
        props.push(prop_bool("has_rect", false));
    }

    TiledObject {
        id,
        name: format!("interaction_{}", area.index),
        object_type: "interaction_area".to_owned(),
        x: Value::from(x),
        y: Value::from(y),
        width: Value::from(width),
        height: Value::from(height),
        rotation: Value::from(0_u32),
        point,
        visible: true,
        properties: props,
    }
}
