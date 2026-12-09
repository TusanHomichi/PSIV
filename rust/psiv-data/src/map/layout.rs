//! Whole-layout replacements (`layout_replace`) and the raw chunk grids.
//!
//! A variant is a decoded layout shipped as a first-class record with its own
//! collision, the way the map's own layout is; the raw chunk grid beside it is what
//! vehicle battle background selection indexes.

use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::de::{self, DeserializeSeed, SeqAccess, Visitor};
use serde::ser::{SerializeSeq, SerializeStruct};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::fmt;

/// A whole-layout replacement, decoded like a base layout.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LayoutVariant {
    /// The variant render.
    pub png: String,
    /// The variant's priority overlay, when it has priority tiles.
    #[serde(default)]
    pub png_over: Option<String>,
    /// Per-plane provenance: which plane changed and its ROM source.
    #[serde(default)]
    pub planes: Vec<VariantPlane>,
    /// The variant's collision grid.
    pub collision: VariantCollision,
    /// The variant's raw chunk grid, when its layout can feed vehicle battle
    /// background selection.
    #[serde(default)]
    pub vehicle_battle: Option<VehicleBattleLayout>,
}

/// One plane of a layout variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VariantPlane {
    /// `fg` or `bg`.
    pub plane: String,
    /// ROM offset of the replacement blob.
    #[serde(default)]
    pub source: Option<String>,
    /// True when the "replacement" is the map's own base blob (one plane of
    /// each retail pair is).
    #[serde(default)]
    pub identical_to_base: bool,
}

/// A variant's collision grid, rows of 4-bit types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct VariantCollision {
    /// The plane collision reads on this map.
    #[serde(default)]
    pub plane: Option<String>,
    /// Width in cells.
    pub width_cells: u32,
    /// Height in cells.
    pub height_cells: u32,
    /// Row-major cell types.
    pub rows: Vec<Vec<u8>>,
}

/// Raw chunk ids in the collision-authoritative layout plane.
///
/// Stored flat in row-major order (`cells`) to avoid thousands of per-row heap
/// allocations across the retail pack, while preserving the exact JSON array-of-rows
/// format on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VehicleBattleLayout {
    /// `fg` or `bg`, matching the decoded map plane.
    pub plane: Option<String>,
    /// Width in 32-pixel chunks.
    pub width_chunks: u32,
    /// Height in 32-pixel chunks.
    pub height_chunks: u32,
    /// Actual row count observed in `rows`.
    row_count: u32,
    /// Actual width observed in row 0 of `rows`.
    row_width: u32,
    /// Row-major raw chunk ids (`row_count * row_width` entries).
    cells: Vec<u16>,
}

impl VehicleBattleLayout {
    /// Returns the slice of chunk ids in row `y`, or `None` if `y` is out of bounds.
    #[must_use]
    pub fn row(&self, y: usize) -> Option<&[u16]> {
        if y >= self.row_count as usize {
            return None;
        }
        let width = self.row_width as usize;
        let start = y * width;
        self.cells.get(start..start + width)
    }

    /// Iterates over the rows from top to bottom as slices.
    pub fn rows(&self) -> impl Iterator<Item = &[u16]> {
        let width = self.row_width as usize;
        (0..self.row_count as usize).map(move |y| {
            let start = y * width;
            &self.cells[start..start + width]
        })
    }

    /// Returns the raw chunk id at `(x, y)`, or `None` outside the grid.
    #[must_use]
    pub fn cell(&self, x: usize, y: usize) -> Option<u16> {
        self.row(y)?.get(x).copied()
    }

    /// All raw chunk ids in row-major order.
    #[must_use]
    pub fn cells(&self) -> &[u16] {
        &self.cells
    }

    /// Number of rows present in the grid.
    #[must_use]
    pub fn row_count(&self) -> usize {
        self.row_count as usize
    }

    /// Number of cells in each row (0 when the grid has no rows).
    #[must_use]
    pub fn row_width(&self) -> usize {
        self.row_width as usize
    }
}

struct FlatChunkRows {
    row_count: u32,
    row_width: u32,
    cells: Vec<u16>,
}

fn deserialize_chunk_rows<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<FlatChunkRows, D::Error> {
    deserializer.deserialize_seq(ChunkRowsVisitor)
}

struct ChunkRowsVisitor;

impl<'de> Visitor<'de> for ChunkRowsVisitor {
    type Value = FlatChunkRows;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array of chunk-id rows")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
        let rows_hint = seq.size_hint().unwrap_or(0);
        let mut cells = Vec::new();
        let mut width = None;
        let mut height = 0_usize;
        while let Some(len) = seq.next_element_seed(ChunkRowSeed { cells: &mut cells })? {
            match width {
                None => {
                    width = Some(len);
                    cells.reserve(len.saturating_mul(rows_hint.saturating_sub(1)));
                }
                Some(first) if first != len => {
                    return Err(de::Error::custom(format!(
                        "chunk row {height} has {len} cells but row 0 has {first}"
                    )));
                }
                Some(_) => {}
            }
            height += 1;
        }
        let too_large = || de::Error::custom("the chunk grid is too large to address");
        let row_width = u32::try_from(width.unwrap_or(0)).map_err(|_| too_large())?;
        let row_count = u32::try_from(height).map_err(|_| too_large())?;
        Ok(FlatChunkRows {
            row_count,
            row_width,
            cells,
        })
    }
}

struct ChunkRowSeed<'a> {
    cells: &'a mut Vec<u16>,
}

impl<'de> DeserializeSeed<'de> for ChunkRowSeed<'_> {
    type Value = usize;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<usize, D::Error> {
        deserializer.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for ChunkRowSeed<'_> {
    type Value = usize;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("an array of u16 chunk ids")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<usize, A::Error> {
        let mut len = 0;
        while let Some(chunk) = seq.next_element::<u16>()? {
            self.cells.push(chunk);
            len += 1;
        }
        Ok(len)
    }
}

impl<'de> Deserialize<'de> for VehicleBattleLayout {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            #[serde(default)]
            plane: Option<String>,
            width_chunks: u32,
            height_chunks: u32,
            #[serde(deserialize_with = "deserialize_chunk_rows")]
            rows: FlatChunkRows,
        }

        let raw = Raw::deserialize(deserializer)?;
        Ok(Self {
            plane: raw.plane,
            width_chunks: raw.width_chunks,
            height_chunks: raw.height_chunks,
            row_count: raw.rows.row_count,
            row_width: raw.rows.row_width,
            cells: raw.rows.cells,
        })
    }
}

struct RowsSerializer<'a>(&'a VehicleBattleLayout);

impl Serialize for RowsSerializer<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.row_count()))?;
        for row in self.0.rows() {
            seq.serialize_element(row)?;
        }
        seq.end()
    }
}

impl Serialize for VehicleBattleLayout {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("VehicleBattleLayout", 4)?;
        state.serialize_field("plane", &self.plane)?;
        state.serialize_field("width_chunks", &self.width_chunks)?;
        state.serialize_field("height_chunks", &self.height_chunks)?;
        state.serialize_field("rows", &RowsSerializer(self))?;
        state.end()
    }
}

impl JsonSchema for VehicleBattleLayout {
    fn schema_name() -> Cow<'static, str> {
        Cow::Borrowed("VehicleBattleLayout")
    }

    fn json_schema(generator: &mut SchemaGenerator) -> Schema {
        /// Raw chunk ids in the collision-authoritative layout plane.
        #[derive(JsonSchema)]
        #[serde(deny_unknown_fields)]
        #[expect(
            dead_code,
            reason = "schema-only proxy preserving the wire format of VehicleBattleLayout"
        )]
        struct Wire {
            /// `fg` or `bg`, matching the decoded map plane.
            #[serde(default)]
            plane: Option<String>,
            /// Width in 32-pixel chunks.
            width_chunks: u32,
            /// Height in 32-pixel chunks.
            height_chunks: u32,
            /// Row-major raw chunk ids.
            rows: Vec<Vec<u16>>,
        }

        Wire::json_schema(generator)
    }
}

#[cfg(test)]
mod tests {
    use super::VehicleBattleLayout;

    #[test]
    fn vehicle_battle_layout_round_trips_and_indexes_flat_storage() {
        let json =
            r#"{"plane":"bg","width_chunks":3,"height_chunks":2,"rows":[[10,20,30],[40,50,60]]}"#;
        let layout: VehicleBattleLayout = serde_json::from_str(json).unwrap();
        assert_eq!(layout.plane.as_deref(), Some("bg"));
        assert_eq!(layout.width_chunks, 3);
        assert_eq!(layout.height_chunks, 2);
        assert_eq!(layout.row_count(), 2);
        assert_eq!(layout.row_width(), 3);
        assert_eq!(layout.cells(), &[10, 20, 30, 40, 50, 60]);
        assert_eq!(layout.row(0), Some(&[10, 20, 30][..]));
        assert_eq!(layout.row(1), Some(&[40, 50, 60][..]));
        assert_eq!(layout.row(2), None);
        assert_eq!(layout.cell(1, 0), Some(20));
        assert_eq!(layout.cell(2, 1), Some(60));
        assert_eq!(layout.cell(3, 0), None);
        assert_eq!(
            layout.rows().collect::<Vec<_>>(),
            vec![&[10, 20, 30][..], &[40, 50, 60][..]]
        );
        let back = serde_json::to_string(&layout).unwrap();
        assert_eq!(back, json);
    }

    #[test]
    fn vehicle_battle_layout_rejects_ragged_rows_and_unknown_fields() {
        let ragged = r#"{"plane":"fg","width_chunks":2,"height_chunks":2,"rows":[[1,2],[3]]}"#;
        let err = serde_json::from_str::<VehicleBattleLayout>(ragged)
            .unwrap_err()
            .to_string();
        assert!(err.contains("chunk row 1 has 1 cells"), "{err}");

        let unknown =
            r#"{"plane":"fg","width_chunks":1,"height_chunks":1,"rows":[[1]],"extra":true}"#;
        assert!(serde_json::from_str::<VehicleBattleLayout>(unknown).is_err());
    }
}
