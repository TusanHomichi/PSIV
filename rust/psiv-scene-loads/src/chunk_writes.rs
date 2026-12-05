//! `scene-chunk-writes`: the pack builder's scene layout-write rows
//! (`psiv_pack::maps::patches::SCENE_CHUNK_WRITES`), for
//! `tests/test_map_patches.py` to hold `psiv_tools/map_patches.py`'s cited
//! copy to. No ROM is read.

use psiv_pack::maps::patches::{SCENE_CHUNK_WRITES, SceneChunkWrite, Via};
use serde::Serialize;

/// One row, in table order, in `psiv_tools.map_patches.SceneChunkWrite`'s
/// field names.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ChunkWriteRow {
    pub scene: &'static str,
    pub map_id: usize,
    pub chunks: &'static [u8],
    pub table: Option<(usize, usize)>,
    pub checks: Vec<(usize, usize, &'static str)>,
    /// `scene`, `map_effects` or `overworld_patches`.
    pub via: &'static str,
}

impl ChunkWriteRow {
    fn of(row: &SceneChunkWrite) -> Self {
        Self {
            scene: row.scene,
            map_id: row.map_id,
            chunks: row.chunks,
            table: row.table,
            checks: row.checks.to_vec(),
            via: match row.via {
                Via::Scene => "scene",
                Via::MapEffects => "map_effects",
                Via::OverworldPatches => "overworld_patches",
            },
        }
    }
}

/// Every row, in table order.
pub fn scene_chunk_writes() -> Vec<ChunkWriteRow> {
    SCENE_CHUNK_WRITES.iter().map(ChunkWriteRow::of).collect()
}

#[cfg(test)]
mod tests {
    use super::scene_chunk_writes;

    #[test]
    fn every_row_is_listed_with_its_source() {
        let rows = scene_chunk_writes();
        let wreckage = rows
            .iter()
            .find(|row| row.scene == "Event_WreckageEngine")
            .unwrap();
        assert_eq!(
            (wreckage.map_id, wreckage.chunks, wreckage.via),
            (0x0B6, &[0xA6][..], "scene")
        );
        assert_eq!(wreckage.checks.len(), 4);
        let psyco = rows
            .iter()
            .find(|row| row.scene == "Cutscene_PsycoWand")
            .unwrap();
        assert_eq!(psyco.via, "map_effects");
        let json = serde_json::to_value(&rows).unwrap();
        assert_eq!(json[0]["table"], serde_json::json!([0x76E58, 21]));
    }
}
