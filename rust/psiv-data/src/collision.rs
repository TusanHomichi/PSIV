//! The 4-bit collision grid: one type per 16x16-pixel cell.

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::de::{self, DeserializeSeed, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::fmt;

use crate::map::CellPos;

/// The collision type of one 16x16-pixel cell.
///
/// `GetChunkAndCollision` assembles a 4-bit code out of the collision flag
/// (bit 14) of the cell's four tiles, adding 1, 2, 4 and 8 for top-left,
/// top-right, bottom-left and bottom-right. It is a set of labels, not a
/// bitmask -- do not do arithmetic on it.
///
/// All sixteen codes are legal: `TileCollNormalPtrs` is a sixteen-entry jump
/// table and every entry goes somewhere. The disassembly names eight of them;
/// the rest are [`CollisionType::Unnamed`], which is not an error and not a
/// fallback. Retail data uses code `$7` in 172 cells across `KadaryInn_F1` and
/// the `ZioFort` maps, and never uses `$A` or `$B` at all.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CollisionType {
    /// Plain walkable ground. Code `$0`.
    Normal = 0x0,
    /// Walkable. Stepping onto it fires a map transition; see [`Self::blocks`].
    /// Code `$1`.
    MapChange = 0x1,
    /// Walkable. The disassembly's name for it; its effect is not decoded.
    /// Code `$2`.
    Recovery = 0x2,
    /// Unnamed code `$3`; routes to `TileColl_Empty` (walkable).
    Unnamed3 = 0x3,
    /// Unnamed code `$4`; routes to `TileColl_Empty` (walkable).
    Unnamed4 = 0x4,
    /// Unnamed code `$5`; routes to `TileColl_Empty` (walkable).
    Unnamed5 = 0x5,
    /// Unnamed code `$6`; routes to `TileColl_Empty` (walkable).
    Unnamed6 = 0x6,
    /// Unnamed code `$7`; routes to `TileColl_Empty` (walkable).
    /// Used by retail `KadaryInn_F1` and the `ZioFort` maps.
    Unnamed7 = 0x7,
    /// Walls, scenery, anything the walker cannot enter. Code `$8`.
    Solid = 0x8,
    /// Blocks on foot. Vehicles are a later increment. Code `$9`.
    Water = 0x9,
    /// Blocks on foot. Code `$A`; unused by retail data.
    Sand = 0xA,
    /// Blocks on foot. Code `$B`; unused by retail data.
    Ice = 0xB,
    /// A shop counter: blocks, and the shop opens from the adjacent cell.
    /// Code `$C`.
    Shop = 0xC,
    /// Unnamed code `$D`; routes to `TileColl_Empty` (walkable).
    UnnamedD = 0xD,
    /// Unnamed code `$E`; routes to `TileColl_Empty` (walkable).
    UnnamedE = 0xE,
    /// Unnamed code `$F`; routes to `TileColl_Empty` (walkable).
    UnnamedF = 0xF,
}

// Keep every resident collision cell (1.85M+ cells across the retail pack) at 1 byte,
// and preserve enum niche optimization so Option<CollisionType> stays 1 byte too.
const _: () = assert!(std::mem::size_of::<CollisionType>() == 1);
const _: () = assert!(std::mem::size_of::<Option<CollisionType>>() == 1);

impl CollisionType {
    /// The eight types the disassembly names, in code order.
    ///
    /// Not every type: [`CollisionType::Unnamed`] covers the other eight codes.
    pub const NAMED: [CollisionType; 8] = [
        CollisionType::Normal,
        CollisionType::MapChange,
        CollisionType::Recovery,
        CollisionType::Solid,
        CollisionType::Water,
        CollisionType::Sand,
        CollisionType::Ice,
        CollisionType::Shop,
    ];

    /// Does this type stop the walker?
    ///
    /// The blocking set is exactly the original's -- types 8 (solid), 9
    /// (water), $A (sand), $B (ice) and $C (shop) -- per the fidelity spine in
    /// docs/RUNTIME_DESIGN.md ("Fidelity spine (field mode)"). It is taken from
    /// `TileCollNormalPtrs`: 8, 9, $A and $B route to `TileColl_Solid` and $C
    /// to `TileColl_Shop`, and both of those are `moveq #1,d2 / rts`. Every
    /// other type routes to `TileColl_Empty`.
    ///
    /// Type 1 (map change) deliberately does **not** block: the walker steps
    /// onto the cell and the warp fires on entry.
    pub const fn blocks(self) -> bool {
        matches!(
            self,
            CollisionType::Solid
                | CollisionType::Water
                | CollisionType::Sand
                | CollisionType::Ice
                | CollisionType::Shop
        )
    }

    /// Constructs an unnamed 4-bit collision type (`$3`-`$7`, `$D`-`$F`).
    ///
    /// These route to `TileColl_Empty` like every code outside the blocking
    /// set, so they are walkable. Kept distinct from [`CollisionType::Normal`]
    /// so the pack round-trips and so a map that leans on one stays visible.
    ///
    /// # Panics
    ///
    /// Panics if `code` is not one of the eight unnamed 4-bit codes
    /// (`0x3..=0x7` or `0xD..=0xF`).
    #[expect(
        non_snake_case,
        reason = "preserves the CollisionType::Unnamed(code) constructor spelling for the 1-byte repr(u8) enum"
    )]
    #[must_use]
    pub const fn Unnamed(code: u8) -> Self {
        match code {
            0x3 => Self::Unnamed3,
            0x4 => Self::Unnamed4,
            0x5 => Self::Unnamed5,
            0x6 => Self::Unnamed6,
            0x7 => Self::Unnamed7,
            0xD => Self::UnnamedD,
            0xE => Self::UnnamedE,
            0xF => Self::UnnamedF,
            _ => panic!("not an unnamed 4-bit collision code"),
        }
    }

    /// The ROM's 4-bit code.
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// Does the disassembly have a name for this code?
    pub const fn is_named(self) -> bool {
        matches!(
            self,
            CollisionType::Normal
                | CollisionType::MapChange
                | CollisionType::Recovery
                | CollisionType::Solid
                | CollisionType::Water
                | CollisionType::Sand
                | CollisionType::Ice
                | CollisionType::Shop
        )
    }

    /// The name the disassembly annotates this code with. Matches the
    /// vocabulary `psiv_tools.layouts.COLLISION_TYPE_NAMES` emits -- and which
    /// the pack manifest carries in `collision.type_names` -- so a Rust message
    /// and a Python one describe a cell the same way.
    pub const fn name(self) -> Option<&'static str> {
        match self {
            CollisionType::Normal => Some("normal"),
            CollisionType::MapChange => Some("map_change"),
            CollisionType::Recovery => Some("recovery"),
            CollisionType::Solid => Some("solid"),
            CollisionType::Water => Some("water"),
            CollisionType::Sand => Some("sand"),
            CollisionType::Ice => Some("ice_block"),
            CollisionType::Shop => Some("shop"),
            CollisionType::Unnamed3
            | CollisionType::Unnamed4
            | CollisionType::Unnamed5
            | CollisionType::Unnamed6
            | CollisionType::Unnamed7
            | CollisionType::UnnamedD
            | CollisionType::UnnamedE
            | CollisionType::UnnamedF => None,
        }
    }
}

impl fmt::Display for CollisionType {
    /// `solid (0x8)`, or `unnamed_7 (0x7)` -- the same spelling
    /// `psiv_tools.layouts.collision_type_name` uses for an unnamed code.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.name() {
            Some(name) => write!(f, "{name} (0x{:X})", self.code()),
            None => write!(f, "unnamed_{0:X} (0x{0:X})", self.code()),
        }
    }
}

/// A collision value that is not a 4-bit code at all.
///
/// The type is a nibble assembled from four tile flags, so `0..=15` is the
/// whole space. A larger number did not come out of `GetChunkAndCollision`, so
/// the pack is wrong rather than merely surprising.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UndefinedCollisionType(pub u8);

impl fmt::Display for UndefinedCollisionType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} is not a collision type; the type is a 4-bit code, so 0..=15",
            self.0
        )
    }
}

impl std::error::Error for UndefinedCollisionType {}

impl TryFrom<u8> for CollisionType {
    type Error = UndefinedCollisionType;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x0 => Ok(CollisionType::Normal),
            0x1 => Ok(CollisionType::MapChange),
            0x2 => Ok(CollisionType::Recovery),
            0x3 => Ok(CollisionType::Unnamed3),
            0x4 => Ok(CollisionType::Unnamed4),
            0x5 => Ok(CollisionType::Unnamed5),
            0x6 => Ok(CollisionType::Unnamed6),
            0x7 => Ok(CollisionType::Unnamed7),
            0x8 => Ok(CollisionType::Solid),
            0x9 => Ok(CollisionType::Water),
            0xA => Ok(CollisionType::Sand),
            0xB => Ok(CollisionType::Ice),
            0xC => Ok(CollisionType::Shop),
            0xD => Ok(CollisionType::UnnamedD),
            0xE => Ok(CollisionType::UnnamedE),
            0xF => Ok(CollisionType::UnnamedF),
            other => Err(UndefinedCollisionType(other)),
        }
    }
}

/// Which plane the collision was read from.
///
/// `GetChunkAndCollision` reads `Map_Layout_BG` when the map record's
/// `$FFFFEC24` byte is non-zero and `Map_Layout_FG` when it is zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Plane {
    /// Foreground plane.
    Fg,
    /// Background plane.
    Bg,
}

/// A map's `collision` section: the grid and which plane produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Collision {
    /// The plane `GetChunkAndCollision` would have read.
    pub plane: Plane,
    /// The raw `$FFFFEC24` byte that selected it.
    pub plane_byte: u8,
    /// One type per cell.
    pub grid: CollisionGrid,
}

/// A map's collision grid: `width` * `height` cells, row-major.
///
/// The grid knows its own shape, but whether that shape is the *right* one is
/// checked against the map's declared dimensions during
/// [`GameData::load`](crate::GameData::load) -- a grid on its own cannot know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollisionGrid {
    width: u32,
    height: u32,
    cells: Vec<CollisionType>,
}

impl CollisionGrid {
    /// Build a grid from row-major cells. Fails if `cells.len()` is not
    /// `width * height`.
    ///
    /// Coordinates are `u32` throughout the crate, matching [`CellPos`] and
    /// [`Dimensions`](crate::Dimensions), so that no caller has to cast to walk
    /// from a position to the cell under it.
    pub fn new(width: u32, height: u32, cells: Vec<CollisionType>) -> Result<Self, String> {
        let expected = (width as usize).saturating_mul(height as usize);
        if cells.len() != expected {
            return Err(format!(
                "a {width}x{height} grid needs {expected} cells, got {}",
                cells.len()
            ));
        }
        Ok(CollisionGrid {
            width,
            height,
            cells,
        })
    }

    /// Width in cells.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in cells.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The type at a cell, or `None` outside the grid.
    pub fn at(&self, x: u32, y: u32) -> Option<CollisionType> {
        if x >= self.width || y >= self.height {
            return None;
        }
        Some(self.cells[y as usize * self.width as usize + x as usize])
    }

    /// The type at a position, or `None` outside the grid.
    pub fn at_pos(&self, pos: CellPos) -> Option<CollisionType> {
        self.at(pos.x, pos.y)
    }

    /// Whether a cell stops the walker. Cells outside the grid block, so a
    /// caller that forgets a bounds check walks into a wall rather than off the
    /// map.
    pub fn blocks_at(&self, x: u32, y: u32) -> bool {
        self.at(x, y).map(CollisionType::blocks).unwrap_or(true)
    }

    /// Whether a position stops the walker; outside the grid blocks.
    pub fn blocks_at_pos(&self, pos: CellPos) -> bool {
        self.blocks_at(pos.x, pos.y)
    }

    /// All cells, row-major.
    pub fn cells(&self) -> &[CollisionType] {
        &self.cells
    }

    /// The rows, top to bottom.
    pub fn rows(&self) -> impl Iterator<Item = &[CollisionType]> {
        self.cells.chunks(self.width.max(1) as usize)
    }

    /// How many cells hold a given type.
    pub fn count_of(&self, kind: CollisionType) -> usize {
        self.cells.iter().filter(|cell| **cell == kind).count()
    }
}

/// A grid's rows, read straight into one row-major buffer.
///
/// `psiv-pack` emits an array of numeric codes per row; a string of hex nibbles
/// is accepted too, since a 4-bit type is exactly one hex character, and that
/// compact form is what serialising a grid produces. Each row is checked
/// against the first as it arrives: a ragged grid has no meaningful width, so
/// it fails on the row that breaks it rather than at the dimension check,
/// which could only report the first row's length and call the map the wrong
/// size.
fn deserialize_grid<'de, D: Deserializer<'de>>(deserializer: D) -> Result<CollisionGrid, D::Error> {
    deserializer.deserialize_seq(RowsVisitor)
}

struct RowsVisitor;

impl<'de> Visitor<'de> for RowsVisitor {
    type Value = CollisionGrid;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array of collision rows, each a hex-nibble string or an array of codes")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let rows_hint = seq.size_hint().unwrap_or(0);
        let mut cells = Vec::new();
        let mut width = None;
        let mut height = 0_usize;
        while let Some(len) = seq.next_element_seed(RowSeed {
            cells: &mut cells,
            row: height,
        })? {
            match width {
                None => {
                    width = Some(len);
                    cells.reserve(len.saturating_mul(rows_hint.saturating_sub(1)));
                }
                Some(first) if first != len => {
                    return Err(de::Error::custom(format!(
                        "collision row {height} has {len} cells but row 0 has {first}"
                    )));
                }
                Some(_) => {}
            }
            height += 1;
        }
        let too_large = || de::Error::custom("the collision grid is too large to address");
        let width = u32::try_from(width.unwrap_or(0)).map_err(|_| too_large())?;
        let height = u32::try_from(height).map_err(|_| too_large())?;
        CollisionGrid::new(width, height, cells).map_err(de::Error::custom)
    }
}

/// One row, its cells appended to the grid's buffer; yields the row's length.
struct RowSeed<'a> {
    cells: &'a mut Vec<CollisionType>,
    row: usize,
}

impl<'de> DeserializeSeed<'de> for RowSeed<'_> {
    type Value = usize;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<usize, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for RowSeed<'_> {
    type Value = usize;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a hex-nibble string or an array of collision codes")
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<usize, E> {
        let row = self.row;
        let mut len = 0;
        for (x, c) in text.chars().enumerate() {
            let code = c.to_digit(16).ok_or_else(|| {
                E::custom(format!("row {row}, cell {x}: {c:?} is not a hex digit"))
            })?;
            let kind = CollisionType::try_from(code as u8)
                .map_err(|e| E::custom(format!("row {row}, cell {x}: {e}")))?;
            self.cells.push(kind);
            len += 1;
        }
        Ok(len)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<usize, A::Error> {
        let row = self.row;
        let mut len = 0;
        while let Some(code) = seq.next_element::<u8>()? {
            let kind = CollisionType::try_from(code)
                .map_err(|e| de::Error::custom(format!("row {row}, cell {len}: {e}")))?;
            self.cells.push(kind);
            len += 1;
        }
        Ok(len)
    }
}

impl<'de> Deserialize<'de> for CollisionGrid {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Unknown fields are ignored rather than denied: the pack carries
        // `plane` and the declared cell counts alongside `rows`. Missing fields
        // stay hard errors -- absence is the dangerous direction, not surplus.
        #[derive(Deserialize)]
        struct Raw {
            #[serde(deserialize_with = "deserialize_grid")]
            rows: CollisionGrid,
        }

        Ok(Raw::deserialize(deserializer)?.rows)
    }
}

impl<'de> Deserialize<'de> for Collision {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            plane: Plane,
            plane_byte: u8,
            width_cells: u32,
            height_cells: u32,
            #[serde(deserialize_with = "deserialize_grid")]
            rows: CollisionGrid,
        }

        let raw = Raw::deserialize(deserializer)?;
        let grid = raw.rows;
        // The section states its own size as well as spelling it out in rows.
        // Disagreement is local and cheap to catch here, so it never reaches the
        // map-level dimension check as a confusing second-order failure.
        if grid.width() != raw.width_cells || grid.height() != raw.height_cells {
            return Err(de::Error::custom(format!(
                "collision rows are {}x{} but the section declares {}x{}",
                grid.width(),
                grid.height(),
                raw.width_cells,
                raw.height_cells
            )));
        }
        Ok(Collision {
            plane: raw.plane,
            plane_byte: raw.plane_byte,
            grid,
        })
    }
}

/// The compact hex-nibble rows a grid serialises to.
fn hex_rows(grid: &CollisionGrid) -> Vec<String> {
    grid.rows()
        .map(|row| {
            row.iter()
                .map(|cell| char::from_digit(u32::from(cell.code()), 16).unwrap_or('0'))
                .collect()
        })
        .collect()
}

impl Serialize for CollisionGrid {
    /// Emits the compact hex-nibble form. Round-tripping a grid normalises it.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;

        let mut state = serializer.serialize_struct("CollisionGrid", 1)?;
        state.serialize_field("rows", &hex_rows(self))?;
        state.end()
    }
}

impl Serialize for Collision {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;

        let mut state = serializer.serialize_struct("Collision", 5)?;
        state.serialize_field("plane", &self.plane)?;
        state.serialize_field("plane_byte", &self.plane_byte)?;
        state.serialize_field("width_cells", &self.grid.width())?;
        state.serialize_field("height_cells", &self.grid.height())?;
        state.serialize_field("rows", &hex_rows(&self.grid))?;
        state.end()
    }
}

fn collision_rows_schema() -> Schema {
    json_schema!({
        "type": "array",
        "description": "Collision rows: each row is either a hex-nibble string or an array of 4-bit collision codes (0..=15).",
        "items": {
            "oneOf": [
                {
                    "type": "string",
                    "pattern": "^[0-9a-fA-F]*$"
                },
                {
                    "type": "array",
                    "items": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": 15
                    }
                }
            ]
        }
    })
}

impl JsonSchema for CollisionGrid {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("CollisionGrid")
    }

    fn json_schema(_generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "properties": {
                "rows": collision_rows_schema()
            },
            "required": ["rows"]
        })
    }
}

impl JsonSchema for Collision {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("Collision")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "description": "A map's collision section: plane selector, declared dimensions, and row-major 4-bit collision cells.",
            "properties": {
                "plane": generator.subschema_for::<Plane>(),
                "plane_byte": generator.subschema_for::<u8>(),
                "width_cells": generator.subschema_for::<u32>(),
                "height_cells": generator.subschema_for::<u32>(),
                "rows": collision_rows_schema()
            },
            "required": ["plane", "plane_byte", "width_cells", "height_cells", "rows"]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocking_set_is_exactly_the_originals() {
        let blocking: Vec<u8> = (0x0..=0xFu8)
            .map(|code| CollisionType::try_from(code).unwrap())
            .filter(|t| t.blocks())
            .map(|t| t.code())
            .collect();
        assert_eq!(blocking, vec![0x8, 0x9, 0xA, 0xB, 0xC]);
        // Type 1 walks; the warp fires on entry.
        assert!(!CollisionType::MapChange.blocks());
        assert!(!CollisionType::Normal.blocks());
        assert!(!CollisionType::Recovery.blocks());
        // Everything the jump table does not send to Solid or Shop is Empty,
        // unnamed codes included. Retail leans on this for code $7.
        assert!(!CollisionType::Unnamed(0x7).blocks());
    }

    #[test]
    fn codes_are_the_roms_codes() {
        assert_eq!(CollisionType::Normal.code(), 0x0);
        assert_eq!(CollisionType::MapChange.code(), 0x1);
        assert_eq!(CollisionType::Recovery.code(), 0x2);
        assert_eq!(CollisionType::Solid.code(), 0x8);
        assert_eq!(CollisionType::Water.code(), 0x9);
        assert_eq!(CollisionType::Sand.code(), 0xA);
        assert_eq!(CollisionType::Ice.code(), 0xB);
        assert_eq!(CollisionType::Shop.code(), 0xC);
        assert_eq!(CollisionType::Unnamed(0x7).code(), 0x7);
    }

    #[test]
    fn every_nibble_is_a_type_and_nothing_larger_is() {
        // `TileCollNormalPtrs` is a sixteen-entry jump table; all sixteen codes
        // are reachable, so none of them may fail to parse.
        for code in 0x0..=0xFu8 {
            let parsed = CollisionType::try_from(code).expect("every nibble is a type");
            assert_eq!(parsed.code(), code);
        }
        for named in CollisionType::NAMED {
            assert_eq!(CollisionType::try_from(named.code()), Ok(named));
            assert!(named.is_named());
        }
        for code in [0x3, 0x4, 0x5, 0x6, 0x7, 0xD, 0xE, 0xF] {
            let parsed = CollisionType::try_from(code).unwrap();
            assert_eq!(parsed, CollisionType::Unnamed(code));
            assert!(!parsed.is_named());
            assert_eq!(parsed.name(), None);
        }
        // 16 and up did not come out of a 4-bit assembly.
        for code in [16u8, 200, 255] {
            assert_eq!(
                CollisionType::try_from(code),
                Err(UndefinedCollisionType(code))
            );
        }
    }

    #[test]
    fn unnamed_codes_display_the_way_python_spells_them() {
        assert_eq!(CollisionType::Unnamed(0x7).to_string(), "unnamed_7 (0x7)");
        assert_eq!(CollisionType::Solid.to_string(), "solid (0x8)");
    }

    #[test]
    fn hex_rows_and_code_rows_produce_the_same_grid() {
        let hex: CollisionGrid =
            serde_json::from_str(r#"{"rows": ["0018", "0189", "88ab", "c210"]}"#).unwrap();
        let codes: CollisionGrid =
            serde_json::from_str(r#"{"rows": [[0,0,1,8],[0,1,8,9],[8,8,10,11],[12,2,1,0]]}"#)
                .unwrap();
        assert_eq!(hex, codes);
        assert_eq!(hex.width(), 4);
        assert_eq!(hex.height(), 4);
        assert_eq!(hex.at(3, 0), Some(CollisionType::Solid));
        assert_eq!(hex.at(0, 3), Some(CollisionType::Shop));
        assert_eq!(hex.at(4, 0), None);
        assert_eq!(hex.count_of(CollisionType::Solid), 4);
    }

    #[test]
    fn a_collision_section_carries_its_plane() {
        let section: Collision = serde_json::from_str(
            r#"{"plane": "bg", "plane_byte": 1, "width_cells": 2, "height_cells": 2,
                 "rows": [[0, 1], [8, 0]]}"#,
        )
        .unwrap();
        assert_eq!(section.plane, Plane::Bg);
        assert_eq!(section.plane_byte, 1);
        assert_eq!(section.grid.at(0, 1), Some(CollisionType::Solid));
    }

    #[test]
    fn a_collision_section_that_misstates_its_own_size_is_rejected() {
        let err = serde_json::from_str::<Collision>(
            r#"{"plane": "fg", "plane_byte": 0, "width_cells": 9, "height_cells": 2,
                 "rows": [[0, 1], [8, 0]]}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("declares 9x2"), "{err}");
    }

    #[test]
    fn blocks_at_treats_outside_as_blocking() {
        let grid: CollisionGrid = serde_json::from_str(r#"{"rows": ["00", "08"]}"#).unwrap();
        assert!(!grid.blocks_at(0, 0));
        assert!(grid.blocks_at(1, 1));
        assert!(grid.blocks_at(2, 0), "outside the grid blocks");
        assert!(grid.blocks_at(0, 99));
    }

    #[test]
    fn ragged_rows_are_rejected() {
        let err = serde_json::from_str::<CollisionGrid>(r#"{"rows": ["0000", "000"]}"#)
            .unwrap_err()
            .to_string();
        assert!(err.contains("row 1 has 3 cells"), "{err}");
    }

    #[test]
    fn unnamed_nibbles_parse_rather_than_fail() {
        // Retail `KadaryInn_F1` and the `ZioFort` maps hold code $7.
        let grid: CollisionGrid = serde_json::from_str(r#"{"rows": ["0000", "00f0"]}"#).unwrap();
        assert_eq!(grid.at(2, 1), Some(CollisionType::Unnamed(0xF)));
        assert!(!grid.blocks_at(2, 1));

        let grid: CollisionGrid = serde_json::from_str(r#"{"rows": [[0, 0], [7, 0]]}"#).unwrap();
        assert_eq!(grid.at(0, 1), Some(CollisionType::Unnamed(0x7)));
    }

    #[test]
    fn a_value_too_big_for_a_nibble_is_rejected_with_its_position() {
        let err = serde_json::from_str::<CollisionGrid>(r#"{"rows": [[0, 0], [99, 0]]}"#)
            .unwrap_err()
            .to_string();
        assert!(err.contains("row 1, cell 0"), "{err}");
        assert!(err.contains("4-bit code"), "{err}");
    }

    #[test]
    fn non_hex_character_is_rejected() {
        let err = serde_json::from_str::<CollisionGrid>(r#"{"rows": ["00z0"]}"#)
            .unwrap_err()
            .to_string();
        assert!(err.contains("not a hex digit"), "{err}");
    }

    #[test]
    fn round_trips_through_the_hex_form() {
        let original: CollisionGrid =
            serde_json::from_str(r#"{"rows": ["0018", "0189", "88ab", "c210"]}"#).unwrap();
        let text = serde_json::to_string(&original).unwrap();
        assert_eq!(text, r#"{"rows":["0018","0189","88ab","c210"]}"#);
        let back: CollisionGrid = serde_json::from_str(&text).unwrap();
        assert_eq!(original, back);
    }
}
