//! Bidirectional Tiled `.tmj` 1.10 <-> PSIV sparse mod patch converter.
//!
//! Exports any packed [`crate::MapRecord`] to a Tiled 1.10 `.tmj` JSON file with:
//! - Map metadata properties (`map_id`, `symbol`, `pack_stem`, `width_cells`, `height_cells`).
//! - `imagelayer` `"backdrop"` referencing `<stem>.png` (and optional `"overlay"` referencing
//!   `<stem>_over.png` when present) so creators edit visually without copying ROM pixels.
//! - `16x16` `tilelayer` `"collision"` backed by a built-in 16-entry tileset (`firstgid: 1`,
//!   GIDs `1..=16` mapping cleanly to all 16 retail collision nibbles `0..=15`).
//! - `objectgroup` layers `"warps"`, `"npcs"`, `"treasure_chests"`, and `"interaction_areas"`
//!   preserving exact 8-pixel NPC positioning (`x_pixels`/`y_pixels`) and the cartridge `+1`
//!   standing-cell shift (`y_cell`).
//!
//! Importing a modified `.tmj` validates every header field, GID, and object coordinate, then
//! emits a 100% shareable zero-ROM sparse delta patch (`collision.rows.cells` tuples plus
//! sparse ID-keyed edits, `"$add"`, and tail `"$delete"` entries) into
//! `<mod-dir>/patches/maps/<stem>.json`.

mod export;
mod import;
mod objects;
#[cfg(test)]
mod tests;

use std::fmt;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::collision::CollisionType;
use crate::ids::MapId;
use crate::map::{Direction, Facing, SpriteFacing};

pub use export::{export_map_to_tmj, export_pack_map_to_tmj};
pub use import::{ImportedMapPatch, import_tmj_to_patch, write_imported_map_patch};

/// Tiled JSON map format version string emitted on export.
pub const TILED_VERSION: &str = "1.10";

/// Tiled editor version string emitted on export.
pub const TILED_EDITOR_VERSION: &str = "1.10.2";

/// Built-in collision tileset name in exported `.tmj` files.
pub const COLLISION_TILESET_NAME: &str = "psiv_collision";

/// First GID of the built-in 16-entry collision tileset (`1..=16` -> codes `0..=15`).
pub const COLLISION_FIRST_GID: u32 = 1;

/// Tiled GID flip-flag bitmask (`bits 28..=31`).
pub const TILED_FLIP_ALL: u32 = 0xF000_0000;

/// Error returned while exporting or importing a Tiled `.tmj` map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TiledError {
    /// Filesystem read/write failure.
    Io {
        /// Target file path.
        path: PathBuf,
        /// Underlying error text.
        message: String,
    },
    /// JSON parse or serialization failure.
    Json {
        /// File or context label.
        context: String,
        /// Underlying error text.
        message: String,
    },
    /// Target map was not found in `manifest.json`.
    MapNotFound(String),
    /// Invalid or unsupported `.tmj` header.
    InvalidHeader(String),
    /// Invalid or unsupported collision layer data or GID.
    InvalidCollision(String),
    /// Invalid object layer, property, or coordinate.
    InvalidObject {
        /// Object layer name.
        layer: String,
        /// Object label (name or id).
        object: String,
        /// Failure detail.
        detail: String,
    },
    /// Patch diffing or validation failed.
    Patch(String),
}

impl TiledError {
    pub(crate) fn io(path: impl Into<PathBuf>, error: impl fmt::Display) -> Self {
        Self::Io {
            path: path.into(),
            message: error.to_string(),
        }
    }

    pub(crate) fn json(context: impl Into<String>, error: impl fmt::Display) -> Self {
        Self::Json {
            context: context.into(),
            message: error.to_string(),
        }
    }

    pub(crate) fn object(
        layer: impl Into<String>,
        object: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self::InvalidObject {
            layer: layer.into(),
            object: object.into(),
            detail: detail.into(),
        }
    }
}

impl fmt::Display for TiledError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, message } => {
                write!(f, "tiled I/O error at {}: {message}", path.display())
            }
            Self::Json { context, message } => write!(f, "tiled JSON error ({context}): {message}"),
            Self::MapNotFound(selector) => {
                write!(f, "map {selector:?} not found in pack manifest.json")
            }
            Self::InvalidHeader(msg) => write!(f, "invalid tiled map header: {msg}"),
            Self::InvalidCollision(msg) => write!(f, "invalid tiled collision layer: {msg}"),
            Self::InvalidObject {
                layer,
                object,
                detail,
            } => write!(
                f,
                "invalid tiled object {object} in layer `{layer}`: {detail}"
            ),
            Self::Patch(msg) => write!(f, "tiled map patch error: {msg}"),
        }
    }
}

impl std::error::Error for TiledError {}

/// Top-level Tiled 1.10 `.tmj` JSON map document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TiledMap {
    /// Always `"map"`.
    #[serde(rename = "type", default = "default_map_type")]
    pub map_type: String,
    /// Tiled format version (`"1.10"`).
    #[serde(default = "default_version")]
    pub version: String,
    /// Tiled editor version (`"1.10.2"`).
    #[serde(default = "default_tiledversion")]
    pub tiledversion: String,
    /// Map orientation (must be `"orthogonal"`).
    #[serde(default = "default_orientation")]
    pub orientation: String,
    /// Tile render order (`"right-down"`).
    #[serde(default = "default_renderorder")]
    pub renderorder: String,
    /// Compression level (`-1` = default).
    #[serde(default = "default_compressionlevel")]
    pub compressionlevel: i32,
    /// Infinite maps are unsupported (`false`).
    #[serde(default)]
    pub infinite: bool,
    /// Map width in 16px collision cells.
    pub width: u32,
    /// Map height in 16px collision cells.
    pub height: u32,
    /// Tile width in pixels (`16`).
    pub tilewidth: u32,
    /// Tile height in pixels (`16`).
    pub tileheight: u32,
    /// Next available Tiled layer ID.
    #[serde(default = "default_next_id")]
    pub nextlayerid: u32,
    /// Next available Tiled object ID.
    #[serde(default = "default_next_id")]
    pub nextobjectid: u32,
    /// Embedded tilesets (built-in 16-entry collision tileset).
    #[serde(default)]
    pub tilesets: Vec<TiledTileset>,
    /// Ordered layers (`backdrop`, optional `overlay`, `collision`, objectgroups).
    #[serde(default)]
    pub layers: Vec<TiledLayer>,
    /// Map-level custom properties (`map_id`, `symbol`, `pack_stem`, ...).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<TiledProperty>,
}

/// Embedded Tiled tileset definition.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TiledTileset {
    /// First global tile ID (`1` for `psiv_collision`).
    pub firstgid: u32,
    /// Tileset name.
    #[serde(default)]
    pub name: String,
    /// Optional external `.tsj`/`.tsx` source (unsupported on import).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Tile width in pixels (`16`).
    #[serde(default)]
    pub tilewidth: u32,
    /// Tile height in pixels (`16`).
    #[serde(default)]
    pub tileheight: u32,
    /// Tile count (`16`).
    #[serde(default)]
    pub tilecount: u32,
    /// Tileset columns (`16`).
    #[serde(default)]
    pub columns: u32,
    /// Outer margin in pixels.
    #[serde(default)]
    pub margin: u32,
    /// Tile spacing in pixels.
    #[serde(default)]
    pub spacing: u32,
    /// Per-tile metadata entries (`0..=15`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiles: Vec<TiledTileMeta>,
    /// Optional tileset properties.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<TiledProperty>,
}

/// Metadata attached to one tile in a Tiled tileset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TiledTileMeta {
    /// Local 0-based tile ID (`0..=15`, matching PSIV collision nibble).
    pub id: u32,
    /// Human-readable tile class/type (`"walkable"`, `"wall"`, ...).
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub tile_type: Option<String>,
    /// Tile custom properties (`code`, `label`, `retail_name`, `blocks`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<TiledProperty>,
}

/// Tile layer payload: integer array (default) or CSV string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TiledLayerData {
    /// Uncompressed array of row-major GIDs.
    Array(Vec<u32>),
    /// Encoded string payload (`"csv"` supported).
    Encoded(String),
}

/// One layer in a Tiled `.tmj` document (`imagelayer`, `tilelayer`, `objectgroup`, or `group`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TiledLayer {
    /// Layer ID.
    #[serde(default)]
    pub id: u32,
    /// Layer name (`"backdrop"`, `"overlay"`, `"collision"`, `"warps"`, `"npcs"`, ...).
    pub name: String,
    /// Layer type (`"imagelayer"`, `"tilelayer"`, `"objectgroup"`, `"group"`).
    #[serde(rename = "type")]
    pub layer_type: String,
    /// Layer visibility in Tiled.
    #[serde(default = "default_true")]
    pub visible: bool,
    /// Layer opacity (kept as raw JSON number so Tiled decimal opacity loads without float ops).
    #[serde(default = "default_opacity")]
    pub opacity: Value,
    /// Layer X tile offset.
    #[serde(default)]
    pub x: i32,
    /// Layer Y tile offset.
    #[serde(default)]
    pub y: i32,
    /// Optional horizontal pixel offset (raw JSON number).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offsetx: Option<Value>,
    /// Optional vertical pixel offset (raw JSON number).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offsety: Option<Value>,
    /// Image path for `imagelayer` (`<stem>.png` / `<stem>_over.png`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Width in cells for `tilelayer`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Height in cells for `tilelayer`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Optional tile data encoding (`"csv"` or omitted for array).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoding: Option<String>,
    /// Optional compression name (must be absent/empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compression: Option<String>,
    /// Tile GIDs for `tilelayer`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<TiledLayerData>,
    /// Objects for `objectgroup`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<TiledObject>,
    /// Child layers for `group` layers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<TiledLayer>,
    /// Layer custom properties.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<TiledProperty>,
}

/// One object in a Tiled `objectgroup` layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TiledObject {
    /// Tiled object ID.
    #[serde(default)]
    pub id: u32,
    /// Human-readable object label.
    #[serde(default)]
    pub name: String,
    /// Object type/class (`"warp"`, `"npc"`, `"treasure_chest"`, `"interaction_area"`).
    #[serde(rename = "type", alias = "class", default)]
    pub object_type: String,
    /// X coordinate in pixels (stored as JSON number so `"128"` and `"128.0"` both parse).
    #[serde(default = "default_zero")]
    pub x: Value,
    /// Y coordinate in pixels (stored as JSON number so `"64"` and `"64.0"` both parse).
    #[serde(default = "default_zero")]
    pub y: Value,
    /// Width in pixels (JSON number).
    #[serde(default = "default_zero")]
    pub width: Value,
    /// Height in pixels (JSON number).
    #[serde(default = "default_zero")]
    pub height: Value,
    /// Rotation in degrees (must be 0 on import).
    #[serde(default = "default_zero")]
    pub rotation: Value,
    /// Whether this object is a Tiled point marker (used for exact pixel NPCs).
    #[serde(default, skip_serializing_if = "is_false")]
    pub point: bool,
    /// Visibility in Tiled.
    #[serde(default = "default_true")]
    pub visible: bool,
    /// Object custom properties.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub properties: Vec<TiledProperty>,
}

/// One Tiled custom property (`name`, `type`, `value`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TiledProperty {
    /// Property key.
    pub name: String,
    /// Tiled property type (`"string"`, `"int"`, `"bool"`, ...).
    #[serde(rename = "type")]
    pub prop_type: String,
    /// JSON value.
    pub value: Value,
}

fn default_map_type() -> String {
    "map".to_owned()
}

fn default_version() -> String {
    TILED_VERSION.to_owned()
}

fn default_tiledversion() -> String {
    TILED_EDITOR_VERSION.to_owned()
}

fn default_orientation() -> String {
    "orthogonal".to_owned()
}

fn default_renderorder() -> String {
    "right-down".to_owned()
}

const fn default_compressionlevel() -> i32 {
    -1
}

const fn default_next_id() -> u32 {
    1
}

const fn default_true() -> bool {
    true
}

const fn is_false(v: &bool) -> bool {
    !*v
}

fn default_opacity() -> Value {
    Value::from(1_u32)
}

fn default_zero() -> Value {
    Value::from(0_u32)
}

pub(crate) fn prop_str(name: &str, value: impl Into<String>) -> TiledProperty {
    TiledProperty {
        name: name.to_owned(),
        prop_type: "string".to_owned(),
        value: Value::String(value.into()),
    }
}

pub(crate) fn prop_int(name: &str, value: i64) -> TiledProperty {
    TiledProperty {
        name: name.to_owned(),
        prop_type: "int".to_owned(),
        value: Value::from(value),
    }
}

pub(crate) fn prop_bool(name: &str, value: bool) -> TiledProperty {
    TiledProperty {
        name: name.to_owned(),
        prop_type: "bool".to_owned(),
        value: Value::Bool(value),
    }
}

/// Parses a JSON number into an exact `i64`, accepting both integer tokens (`128`)
/// and whole-number decimal tokens (`128.0`, `128.00`) emitted by Tiled GUI without
/// using any floating-point types or arithmetic.
pub(crate) fn parse_exact_json_int(value: &Value, label: &str) -> Result<i64, String> {
    let Value::Number(num) = value else {
        return Err(format!("{label}: expected integer number, got {value}"));
    };
    if let Some(i) = num.as_i64() {
        return Ok(i);
    }
    if let Some(u) = num.as_u64() {
        return i64::try_from(u).map_err(|_| format!("{label}: integer {u} overflows i64"));
    }
    let raw = num.to_string();
    if let Some((int_part, frac_part)) = raw.split_once('.') {
        if !frac_part.is_empty() && frac_part.bytes().all(|b| b == b'0') {
            return int_part
                .parse::<i64>()
                .map_err(|_| format!("{label}: integer {raw} out of i64 range"));
        }
        return Err(format!(
            "{label}: fractional coordinate {raw} is not an exact integer"
        ));
    }
    Err(format!("{label}: unsupported numeric value {raw}"))
}

/// Parses a JSON number into a non-negative `u32`.
pub(crate) fn parse_exact_json_u32(value: &Value, label: &str) -> Result<u32, String> {
    let signed = parse_exact_json_int(value, label)?;
    u32::try_from(signed).map_err(|_| format!("{label}: expected non-negative u32, got {signed}"))
}

pub(crate) fn find_prop<'a>(
    props: &'a [TiledProperty],
    name: &str,
    context: &str,
) -> Result<Option<&'a TiledProperty>, String> {
    let mut matches = props.iter().filter(|p| p.name == name);
    let Some(first) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() {
        return Err(format!("{context}: duplicate property `{name}`"));
    }
    Ok(Some(first))
}

pub(crate) fn get_str_prop(
    props: &[TiledProperty],
    name: &str,
    context: &str,
) -> Result<Option<String>, String> {
    let Some(prop) = find_prop(props, name, context)? else {
        return Ok(None);
    };
    prop.value
        .as_str()
        .map(|s| Some(s.to_owned()))
        .ok_or_else(|| format!("{context}: property `{name}` must be a string"))
}

pub(crate) fn get_bool_prop(
    props: &[TiledProperty],
    name: &str,
    context: &str,
) -> Result<Option<bool>, String> {
    let Some(prop) = find_prop(props, name, context)? else {
        return Ok(None);
    };
    prop.value
        .as_bool()
        .map(Some)
        .ok_or_else(|| format!("{context}: property `{name}` must be a bool"))
}

pub(crate) fn get_u32_prop(
    props: &[TiledProperty],
    name: &str,
    context: &str,
) -> Result<Option<u32>, String> {
    let Some(prop) = find_prop(props, name, context)? else {
        return Ok(None);
    };
    parse_exact_json_u32(&prop.value, &format!("{context}.{name}")).map(Some)
}

pub(crate) fn get_u16_prop(
    props: &[TiledProperty],
    name: &str,
    context: &str,
) -> Result<Option<u16>, String> {
    let Some(val) = get_u32_prop(props, name, context)? else {
        return Ok(None);
    };
    u16::try_from(val)
        .map(Some)
        .map_err(|_| format!("{context}: property `{name}` value {val} exceeds u16::MAX"))
}

pub(crate) fn get_u8_prop(
    props: &[TiledProperty],
    name: &str,
    context: &str,
) -> Result<Option<u8>, String> {
    let Some(val) = get_u32_prop(props, name, context)? else {
        return Ok(None);
    };
    u8::try_from(val)
        .map(Some)
        .map_err(|_| format!("{context}: property `{name}` value {val} exceeds u8::MAX"))
}

/// Human-readable Tiled tileset label for each 4-bit PSIV collision code (`0..=15`).
#[must_use]
pub const fn collision_tile_label(code: u8) -> &'static str {
    match code {
        0x0 => "walkable",
        0x1 => "warp",
        0x2 => "recovery",
        0x3 => "unnamed_3",
        0x4 => "unnamed_4",
        0x5 => "unnamed_5",
        0x6 => "unnamed_6",
        0x7 => "unnamed_7",
        0x8 => "wall",
        0x9 => "water",
        0xA => "sand",
        0xB => "ice",
        0xC => "shop",
        0xD => "unnamed_d",
        0xE => "unnamed_e",
        0xF => "unnamed_f",
        _ => "invalid",
    }
}

/// Retail disassembly name for each 4-bit collision code (`0..=15`).
#[must_use]
pub fn collision_retail_name(kind: CollisionType) -> String {
    match kind.name() {
        Some(name) => name.to_owned(),
        None => format!("unnamed_{:x}", kind.code()),
    }
}

pub(crate) fn direction_name(dir: Direction) -> &'static str {
    match dir {
        Direction::Down => "down",
        Direction::Up => "up",
        Direction::Right => "right",
        Direction::Left => "left",
    }
}

pub(crate) fn sprite_facing_name(facing: SpriteFacing) -> &'static str {
    match facing {
        SpriteFacing::Down => "down",
        SpriteFacing::Up => "up",
        SpriteFacing::Left => "left",
        SpriteFacing::Right => "right",
        SpriteFacing::Unknown => "unknown",
    }
}

pub(crate) fn parse_direction(raw: &str, context: &str) -> Result<Direction, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "down" => Ok(Direction::Down),
        "up" => Ok(Direction::Up),
        "right" => Ok(Direction::Right),
        "left" => Ok(Direction::Left),
        other => Err(format!(
            "{context}: invalid facing `{other}` (expected down, up, right, or left)"
        )),
    }
}

pub(crate) fn parse_sprite_facing(raw: &str, context: &str) -> Result<SpriteFacing, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "down" => Ok(SpriteFacing::Down),
        "up" => Ok(SpriteFacing::Up),
        "left" => Ok(SpriteFacing::Left),
        "right" => Ok(SpriteFacing::Right),
        "unknown" => Ok(SpriteFacing::Unknown),
        other => Err(format!(
            "{context}: invalid sprite_facing `{other}` (expected down, up, left, right, or unknown)"
        )),
    }
}

pub(crate) const fn direction_byte(dir: Direction) -> u8 {
    match dir {
        Direction::Down => 0,
        Direction::Up => 4,
        Direction::Right => 8,
        Direction::Left => 12,
    }
}

pub(crate) const fn byte_direction(id: u8) -> Option<Direction> {
    match id {
        0 => Some(Direction::Down),
        4 => Some(Direction::Up),
        8 => Some(Direction::Right),
        12 => Some(Direction::Left),
        _ => None,
    }
}

/// Resolves `Facing` from optional `facing` string and `facing_id` integer properties,
/// allowing creators to edit either the human-readable direction name or raw byte.
pub(crate) fn resolve_facing(
    facing_str: Option<&str>,
    facing_id: Option<u8>,
    base_facing: Option<&Facing>,
    context: &str,
) -> Result<Facing, String> {
    match (facing_str, facing_id) {
        (Some(name), Some(id)) => {
            let dir = parse_direction(name, context)?;
            let dir_id = direction_byte(dir);
            if id == dir_id {
                return Ok(Facing {
                    id,
                    name: Some(dir),
                });
            }
            // If only one of the two changed relative to base, prefer the edited one.
            if let Some(base) = base_facing {
                let name_changed = base.name != Some(dir);
                let id_changed = base.id != id;
                if name_changed && !id_changed {
                    return Ok(Facing {
                        id: dir_id,
                        name: Some(dir),
                    });
                }
                if id_changed && !name_changed {
                    return Ok(Facing {
                        id,
                        name: byte_direction(id),
                    });
                }
            }
            Err(format!(
                "{context}: conflicting `facing` ({name:?}, byte {dir_id}) and `facing_id` ({id})"
            ))
        }
        (Some(name), None) => {
            let dir = parse_direction(name, context)?;
            Ok(Facing {
                id: direction_byte(dir),
                name: Some(dir),
            })
        }
        (None, Some(id)) => Ok(Facing {
            id,
            name: byte_direction(id),
        }),
        (None, None) => Ok(base_facing.cloned().unwrap_or(Facing {
            id: 0,
            name: Some(Direction::Down),
        })),
    }
}

/// Parses a decimal or `0x`-prefixed hexadecimal [`MapId`].
pub(crate) fn parse_map_id_selector(raw: &str) -> Option<MapId> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u16::from_str_radix(hex, 16).ok().map(MapId)
    } else {
        trimmed.parse::<u16>().ok().map(MapId)
    }
}

/// Extracts the file stem from a pack-relative map JSON path (`maps/010_Piata.json` -> `010_Piata`).
pub(crate) fn stem_from_map_json_path(json_path: &str) -> String {
    let trimmed = json_path.strip_prefix("maps/").unwrap_or(json_path);
    trimmed.strip_suffix(".json").unwrap_or(trimmed).to_owned()
}
