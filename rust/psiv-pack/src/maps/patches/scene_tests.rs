//! Citation rows for the scene/atlas contract: every row of
//! [`SCENE_CHUNK_WRITES`], the atlas-producing ones and the guard-only ones
//! whose chunks map-load effects or overworld hooks supply.
use super::*;

pub(in crate::maps) fn cited_rows(
    rom: &[u8],
) -> BTreeMap<&'static str, Vec<(usize, BTreeSet<u16>)>> {
    let mut rows: BTreeMap<&'static str, Vec<(usize, BTreeSet<u16>)>> = BTreeMap::new();
    for row in SCENE_CHUNK_WRITES {
        let chunks = row_chunks(rom, row)
            .unwrap()
            .into_iter()
            .map(u16::from)
            .collect();
        let entry = rows.entry(row.scene).or_default();
        assert!(
            !entry.iter().any(|(map_id, _)| *map_id == row.map_id),
            "{} repeated for map {:#05x}",
            row.scene,
            row.map_id
        );
        entry.push((row.map_id, chunks));
    }
    rows
}

#[test]
fn guard_only_rows_pin_their_own_writes_without_adding_atlas_chunks() {
    let Some(rom) = crate::test_support::retail_rom("scene guard rows") else {
        return;
    };
    let guards: Vec<_> = SCENE_CHUNK_WRITES
        .iter()
        .filter(|row| row.via != Via::Scene)
        .collect();
    assert_eq!(guards.len(), 5);
    for row in guards {
        assert!(!row_chunks(rom.bytes(), row).unwrap().is_empty());
        assert_eq!(
            SCENE_CHUNK_WRITES
                .iter()
                .filter(|r| r.scene == row.scene && r.map_id == row.map_id)
                .count(),
            1
        );
        for &(at, _, _) in row.checks {
            let mut broken = rom.bytes().to_vec();
            broken[at] ^= 1;
            assert!(row_chunks(&broken, row).unwrap_err().0.contains(row.scene));
        }
    }
}
