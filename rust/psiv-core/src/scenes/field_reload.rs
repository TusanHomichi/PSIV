//! What the cartridge's field reload costs on each map.
//!
//! `FieldRoutine_Cutscene` answers a zero return with `GameMode_LoadFieldMap`
//! (`ps4.asm:120745-120746`, `:107505-107635`). The mode's frames are map-load
//! work - Kosinski and Nemesis decompression of the map's art, the chunk walk,
//! `MapDataManager`, then `Pal_FadeIn` - which the CPU spends between
//! `VInt_Prepare` waits, so the count is a property of the map and not a
//! constant. [`field_reload_rows`] is the measured count per map: the rows
//! the oracle log spends in game mode 8, `Pal_FadeIn`'s 16 included.
//!
//! The values come from `psiv-oracle reload-frames` (tape 35's field
//! prefix with a map patch, `Event_Index = $8000` firing `Event_NoEvent`).
//! Each row carries two counts: the saved music word equal to the map's own
//! (the load's music branch not taken) and different (taken: one more
//! `VInt_Prepare`, which a few maps absorb). Three anchors tie that fixture
//! to organic captures: the principal's own end on map `$14` (tape 07, 55
//! rows, the music branch taken) and the two flight landings (`$18D` 52,
//! `$BF` 42, tape 35). `docs/scenes/FIELD_RELOAD.md` has the method, the
//! receipts and the limits.

/// `(map id, rows, rows with the music branch taken)`, sorted by map id.
static ROWS: &[(u16, u16, u16)] = &[
    // BEGIN GENERATED: cargo run --locked --quiet --manifest-path rust/Cargo.toml -p psiv-oracle -- reload-frames --write-table <this file>
    (0x000, 60, 61),
    (0x001, 52, 53),
    (0x002, 41, 42),
    (0x010, 59, 59),
    (0x011, 44, 45),
    (0x012, 44, 45),
    (0x013, 67, 68),
    (0x014, 54, 55),
    (0x015, 47, 48),
    (0x016, 45, 46),
    (0x017, 46, 47),
    (0x018, 71, 72),
    (0x019, 57, 58),
    (0x01a, 60, 61),
    (0x01b, 55, 56),
    (0x01c, 56, 57),
    (0x01d, 74, 75),
    (0x01e, 49, 49),
    (0x01f, 65, 66),
    (0x020, 67, 68),
    (0x021, 56, 57),
    (0x022, 67, 68),
    (0x023, 67, 68),
    (0x024, 72, 73),
    (0x025, 64, 65),
    (0x026, 60, 61),
    (0x027, 57, 58),
    (0x028, 68, 69),
    (0x029, 58, 59),
    (0x02a, 56, 57),
    (0x02b, 37, 38),
    (0x02c, 60, 61),
    (0x02d, 42, 43),
    (0x039, 59, 59),
    (0x03a, 81, 81),
    (0x03b, 65, 66),
    (0x03c, 60, 61),
    (0x03d, 57, 58),
    (0x03e, 57, 58),
    (0x03f, 58, 59),
    (0x040, 59, 59),
    (0x041, 63, 64),
    (0x042, 63, 64),
    (0x043, 66, 67),
    (0x044, 64, 65),
    (0x045, 63, 64),
    (0x046, 62, 63),
    (0x047, 37, 38),
    (0x048, 38, 39),
    (0x049, 38, 39),
    (0x04a, 38, 39),
    (0x04b, 59, 59),
    (0x04c, 67, 68),
    (0x04d, 64, 65),
    (0x04e, 58, 59),
    (0x04f, 67, 68),
    (0x050, 67, 68),
    (0x051, 64, 65),
    (0x052, 60, 61),
    (0x053, 65, 66),
    (0x054, 59, 59),
    (0x055, 51, 52),
    (0x056, 57, 58),
    (0x057, 72, 73),
    (0x058, 51, 52),
    (0x059, 56, 57),
    (0x05a, 67, 68),
    (0x05b, 65, 66),
    (0x05c, 71, 72),
    (0x05d, 56, 57),
    (0x05e, 53, 54),
    (0x05f, 56, 57),
    (0x060, 56, 57),
    (0x061, 64, 65),
    (0x062, 61, 62),
    (0x063, 92, 93),
    (0x064, 74, 75),
    (0x065, 68, 69),
    (0x066, 56, 57),
    (0x067, 56, 57),
    (0x068, 59, 59),
    (0x069, 75, 76),
    (0x06a, 72, 73),
    (0x06b, 57, 58),
    (0x06c, 51, 52),
    (0x06d, 56, 57),
    (0x06e, 56, 57),
    (0x06f, 61, 62),
    (0x070, 55, 56),
    (0x071, 63, 64),
    (0x072, 57, 58),
    (0x073, 59, 59),
    (0x074, 72, 73),
    (0x075, 52, 53),
    (0x076, 57, 58),
    (0x077, 62, 63),
    (0x078, 61, 62),
    (0x079, 57, 58),
    (0x07a, 60, 61),
    (0x07b, 59, 59),
    (0x07c, 61, 62),
    (0x07d, 58, 59),
    (0x07e, 66, 67),
    (0x07f, 63, 64),
    (0x080, 63, 64),
    (0x081, 40, 41),
    (0x082, 57, 57),
    (0x083, 51, 52),
    (0x084, 63, 64),
    (0x085, 51, 52),
    (0x086, 52, 53),
    (0x087, 55, 56),
    (0x088, 52, 53),
    (0x089, 51, 52),
    (0x08a, 53, 54),
    (0x08b, 53, 54),
    (0x08c, 52, 52),
    (0x08d, 53, 54),
    (0x08e, 53, 54),
    (0x08f, 53, 54),
    (0x090, 51, 52),
    (0x091, 61, 62),
    (0x092, 55, 56),
    (0x093, 42, 43),
    (0x094, 42, 43),
    (0x095, 42, 43),
    (0x096, 42, 43),
    (0x097, 42, 43),
    (0x098, 41, 42),
    (0x099, 42, 43),
    (0x09a, 44, 45),
    (0x09b, 42, 43),
    (0x09c, 42, 43),
    (0x09d, 42, 43),
    (0x09e, 42, 43),
    (0x09f, 42, 43),
    (0x0a0, 42, 43),
    (0x0a1, 42, 43),
    (0x0a2, 44, 45),
    (0x0a3, 44, 45),
    (0x0a4, 44, 45),
    (0x0a6, 44, 45),
    (0x0a7, 45, 46),
    (0x0a8, 44, 45),
    (0x0a9, 44, 45),
    (0x0aa, 44, 45),
    (0x0ab, 44, 45),
    (0x0ac, 49, 50),
    (0x0ad, 49, 50),
    (0x0ae, 43, 44),
    (0x0af, 42, 43),
    (0x0b0, 42, 43),
    (0x0b1, 43, 44),
    (0x0b2, 42, 43),
    (0x0b3, 42, 43),
    (0x0b4, 42, 43),
    (0x0b5, 42, 43),
    (0x0b6, 52, 53),
    (0x0b7, 44, 45),
    (0x0b8, 44, 45),
    (0x0b9, 44, 45),
    (0x0ba, 45, 46),
    (0x0bb, 54, 55),
    (0x0bc, 54, 55),
    (0x0bd, 54, 55),
    (0x0be, 53, 54),
    (0x0bf, 42, 42),
    (0x0c0, 44, 45),
    (0x0c1, 54, 55),
    (0x0c2, 44, 45),
    (0x0c3, 45, 46),
    (0x0c4, 46, 47),
    (0x0c5, 48, 49),
    (0x0c6, 48, 49),
    (0x0c7, 48, 49),
    (0x0c8, 48, 49),
    (0x0c9, 48, 49),
    (0x0ca, 48, 49),
    (0x0cb, 48, 49),
    (0x0cc, 48, 49),
    (0x0cd, 48, 49),
    (0x0ce, 59, 60),
    (0x0cf, 48, 49),
    (0x0d0, 49, 50),
    (0x0d1, 48, 49),
    (0x0d2, 48, 49),
    (0x0d3, 46, 47),
    (0x0d4, 42, 43),
    (0x0d5, 48, 49),
    (0x0d6, 48, 49),
    (0x0d7, 45, 46),
    (0x0d8, 34, 35),
    (0x0d9, 34, 35),
    (0x0da, 34, 35),
    (0x0db, 34, 35),
    (0x0e0, 59, 59),
    (0x0e1, 56, 57),
    (0x0e2, 57, 58),
    (0x0e3, 55, 56),
    (0x0e4, 70, 71),
    (0x0e5, 55, 56),
    (0x0e6, 59, 59),
    (0x0e7, 71, 72),
    (0x0e8, 55, 56),
    (0x0e9, 55, 56),
    (0x0ea, 55, 56),
    (0x0eb, 55, 56),
    (0x0ec, 43, 44),
    (0x0ed, 51, 52),
    (0x0f0, 44, 45),
    (0x0f1, 44, 45),
    (0x0f2, 41, 42),
    (0x0f3, 41, 42),
    (0x0f4, 41, 42),
    (0x0f5, 41, 42),
    (0x0f6, 50, 51),
    (0x0f7, 43, 44),
    (0x0f8, 43, 44),
    (0x0f9, 43, 44),
    (0x0fa, 43, 44),
    (0x0fb, 47, 48),
    (0x0fc, 41, 42),
    (0x0fd, 41, 42),
    (0x0fe, 44, 45),
    (0x100, 43, 44),
    (0x101, 43, 44),
    (0x102, 43, 44),
    (0x103, 43, 44),
    (0x104, 43, 44),
    (0x105, 43, 44),
    (0x106, 43, 44),
    (0x107, 43, 44),
    (0x108, 42, 43),
    (0x120, 68, 69),
    (0x121, 65, 66),
    (0x122, 59, 60),
    (0x123, 54, 55),
    (0x124, 67, 68),
    (0x125, 55, 56),
    (0x126, 69, 70),
    (0x127, 55, 56),
    (0x128, 60, 61),
    (0x129, 55, 56),
    (0x12a, 63, 64),
    (0x12b, 55, 56),
    (0x12c, 55, 56),
    (0x12d, 59, 60),
    (0x12e, 57, 58),
    (0x12f, 53, 54),
    (0x130, 53, 54),
    (0x131, 58, 59),
    (0x132, 68, 69),
    (0x133, 80, 81),
    (0x134, 57, 58),
    (0x136, 59, 60),
    (0x137, 54, 55),
    (0x138, 54, 55),
    (0x139, 63, 64),
    (0x13a, 59, 60),
    (0x13b, 54, 55),
    (0x13c, 59, 60),
    (0x13d, 59, 60),
    (0x13e, 54, 55),
    (0x13f, 52, 53),
    (0x140, 59, 60),
    (0x141, 54, 55),
    (0x142, 55, 56),
    (0x143, 63, 64),
    (0x144, 54, 55),
    (0x145, 53, 54),
    (0x146, 53, 54),
    (0x147, 54, 55),
    (0x148, 57, 58),
    (0x149, 54, 55),
    (0x14a, 58, 59),
    (0x14b, 54, 55),
    (0x14c, 46, 47),
    (0x14d, 40, 41),
    (0x14e, 50, 51),
    (0x14f, 58, 59),
    (0x150, 52, 53),
    (0x151, 55, 56),
    (0x152, 52, 53),
    (0x153, 53, 54),
    (0x154, 57, 58),
    (0x155, 55, 56),
    (0x156, 53, 54),
    (0x157, 58, 59),
    (0x158, 43, 44),
    (0x159, 46, 47),
    (0x15a, 43, 44),
    (0x15b, 46, 47),
    (0x15c, 51, 52),
    (0x15d, 42, 43),
    (0x15e, 42, 43),
    (0x15f, 44, 45),
    (0x160, 47, 48),
    (0x161, 64, 65),
    (0x162, 64, 65),
    (0x163, 52, 53),
    (0x164, 50, 51),
    (0x165, 60, 61),
    (0x166, 44, 45),
    (0x167, 55, 56),
    (0x168, 41, 42),
    (0x169, 39, 40),
    (0x16a, 55, 56),
    (0x16b, 44, 45),
    (0x16c, 49, 50),
    (0x16d, 46, 47),
    (0x16e, 42, 43),
    (0x16f, 43, 44),
    (0x170, 53, 54),
    (0x171, 51, 52),
    (0x172, 50, 51),
    (0x173, 56, 57),
    (0x174, 50, 51),
    (0x175, 50, 51),
    (0x176, 50, 51),
    (0x177, 50, 51),
    (0x178, 50, 51),
    (0x179, 55, 56),
    (0x17a, 50, 51),
    (0x17b, 51, 52),
    (0x17c, 50, 51),
    (0x17d, 50, 51),
    (0x17e, 50, 51),
    (0x17f, 50, 51),
    (0x180, 50, 51),
    (0x181, 50, 51),
    (0x182, 50, 51),
    (0x183, 50, 51),
    (0x184, 55, 56),
    (0x185, 60, 61),
    (0x186, 50, 51),
    (0x187, 50, 51),
    (0x188, 60, 61),
    (0x189, 60, 61),
    (0x18a, 60, 61),
    (0x18b, 60, 61),
    (0x18c, 35, 36),
    (0x18d, 52, 52),
    (0x18e, 52, 53),
    (0x18f, 35, 36),
    (0x190, 52, 53),
    (0x191, 53, 54),
    (0x192, 62, 63),
    (0x193, 52, 53),
    (0x194, 52, 53),
    (0x195, 52, 53),
    (0x196, 52, 53),
    (0x197, 52, 53),
    (0x198, 58, 59),
    (0x199, 43, 44),
    (0x19a, 42, 43),
    (0x19b, 42, 43),
    (0x19c, 48, 49),
    (0x19d, 48, 49),
    (0x19e, 48, 49),
    (0x19f, 53, 54),
    (0x1a0, 38, 39),
    // END GENERATED
];

/// Maps whose row is a proxy: an entry event owns the field before the
/// cutscene can fire, so the row is the fixture's own first load of the map,
/// the same routine. On the 27 maps both could measure the two differ by up to
/// two frames (`docs/scenes/FIELD_RELOAD.md`).
static PROXY_MAPS: &[u16] = &[
    // BEGIN GENERATED PROXY
    0x000, 0x001, 0x017, 0x05e, 0x093, 0x098, 0x099, 0x0c0, 0x0c4, 0x0ec, 0x0f0, 0x0f6, 0x0fb,
    0x0fc, 0x14d, 0x171, 0x190,
    // END GENERATED PROXY
];

/// The measured frames `GameMode_LoadFieldMap` spends on `map`, `Pal_FadeIn`
/// included, with the music branch taken or not; `None` for a map the pack
/// does not have.
#[must_use]
pub fn field_reload_rows(map: u16, music_written: bool) -> Option<u16> {
    ROWS.binary_search_by_key(&map, |&(id, _, _)| id)
        .ok()
        .map(|index| {
            let (_, plain, music) = ROWS[index];
            if music_written { music } else { plain }
        })
}

/// Whether `map`'s row is the first-load proxy rather than a cutscene-return
/// measurement.
#[must_use]
pub fn field_reload_is_proxy(map: u16) -> bool {
    PROXY_MAPS.binary_search(&map).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_sorted_and_every_row_includes_the_fade() {
        assert!(ROWS.len() > 300);
        assert!(ROWS.windows(2).all(|pair| pair[0].0 < pair[1].0));
        assert!(
            ROWS.iter()
                .all(|&(_, plain, music)| plain >= 16 && music >= plain && music < 400)
        );
        assert!(PROXY_MAPS.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(
            PROXY_MAPS
                .iter()
                .all(|&map| field_reload_rows(map, false).is_some())
        );
        assert!(field_reload_is_proxy(0) && !field_reload_is_proxy(0x14));
    }

    /// The two tape-35 landings and the principal's organic end (tape 07).
    /// The landings took the music branch ($9B to $89) but absorbed its frame.
    const ORGANIC: [(u16, u16, u16); 3] = [(0x18D, 52, 52), (0xBF, 42, 42), (0x14, 54, 55)];

    fn anchor_mismatches(rows: &[(u16, u16, u16)]) -> Vec<u16> {
        ORGANIC
            .iter()
            .filter_map(|row| (!rows.contains(row)).then_some(row.0))
            .collect()
    }

    #[test]
    fn the_organic_anchors_are_in_the_table() {
        assert_eq!(anchor_mismatches(ROWS), Vec::<u16>::new());
        for (map, plain, music) in ORGANIC {
            assert_eq!(field_reload_rows(map, false), Some(plain));
            assert_eq!(field_reload_rows(map, true), Some(music));
            assert!(!field_reload_is_proxy(map), "organic map {map:#x}");
        }
    }

    #[test]
    fn changed_and_missing_organic_counts_identify_the_affected_maps() {
        let mut rows = ROWS.to_vec();
        rows.iter_mut().find(|row| row.0 == 0x14).unwrap().1 = 53;
        assert_eq!(anchor_mismatches(&rows), [0x14]);
        rows.retain(|row| row.0 != 0x18D);
        assert_eq!(anchor_mismatches(&rows), [0x18D, 0x14]);
    }

    #[test]
    fn the_reload_table_names_exactly_the_retail_pack_maps() {
        #[derive(serde::Deserialize)]
        struct Manifest {
            maps: Vec<Map>,
        }
        #[derive(serde::Deserialize)]
        struct Map {
            id: u16,
        }

        let Some(pack) = psiv_testkit::runtime_pack("manifest.json") else {
            return;
        };
        let bytes = std::fs::read(pack.join("manifest.json")).unwrap();
        let manifest: Manifest = serde_json::from_slice(&bytes).unwrap();
        let mut packed: Vec<_> = manifest.maps.into_iter().map(|map| map.id).collect();
        packed.sort_unstable();
        let measured: Vec<_> = ROWS.iter().map(|row| row.0).collect();
        assert_eq!(measured, packed);
    }
}
