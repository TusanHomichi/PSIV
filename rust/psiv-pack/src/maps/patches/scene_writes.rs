//! The scene layout writes the atlas must carry: [`SCENE_CHUNK_WRITES`], the
//! one cited table (`psiv_tools/map_patches.py` keeps the citations, and
//! `tests/test_map_patches.py` holds its rows to these), and the Garuberk
//! Tower door tables. `rust/psiv-pack/tests/scene_chunk_atlas.rs` holds the
//! compiled scene registry and a built pack to both.

use std::collections::BTreeSet;

use super::refuse;
use crate::PackError;

pub(super) const GARUBERK_DOOR_OPENING_1: u8 = 0x03;
pub(super) const GARUBERK_DOOR_OPENING_2: u8 = 0x04;
/// The four door tables: `(offset, length)`, `$FF`-terminated rows of
/// delay and two chunks.
const GARUBERK_DOOR_TABLES: [(usize, usize); 4] =
    [(0x6F4D4, 28), (0x6F588, 28), (0x6F714, 16), (0x6F894, 16)];
/// The closed-door guards (`cmpi.b #$38`) the tables are read behind.
const GARUBERK_DOOR_CHECKS: [(usize, usize, &str); 2] = [
    (
        0x6F478,
        4,
        "3b56c2ed5644af7d34a8f1c88fbe72d1df7f628813d46fc67d55ce9af56c94ed",
    ),
    (
        0x6F52E,
        4,
        "3b56c2ed5644af7d34a8f1c88fbe72d1df7f628813d46fc67d55ce9af56c94ed",
    ),
];

/// Which atlas source resolves a row's writes at runtime
/// (`write_scene_map_chunks`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Via {
    /// A raw tile this table adds to the map's atlas.
    Scene,
    /// A raw tile the map's own `MapDataManager` writes already put there.
    MapEffects,
    /// The composed FG-over-BG pair a paged overworld hook carries.
    OverworldPatches,
}

/// One transcribed scene's live layout writes on one map.
#[derive(Debug)]
pub struct SceneChunkWrite {
    /// The registry name (`psiv_core::SCENES`).
    pub scene: &'static str,
    /// The map the write lands on.
    pub map_id: usize,
    /// The literal chunk ids it writes.
    pub chunks: &'static [u8],
    /// A ROM chunk table the scene walks instead: `(offset, length)`, `$FF`
    /// terminated.
    pub table: Option<(usize, usize)>,
    /// `(offset, length, sha256)` pins on the writes in the image, so a moved
    /// write fails the build instead of shipping an atlas the scene cannot
    /// use.
    pub checks: &'static [(usize, usize, &'static str)],
    /// Which atlas source resolves it.
    pub via: Via,
}

/// Every `WriteMapChunks` in the scene registry, by map: the atlas must carry
/// each chunk's pixels and collision (`write_scene_map_chunks` refuses a
/// write it cannot resolve, #67). Only [`Via::Scene`] rows add atlas chunks;
/// the others are recorded so `rust/psiv-pack/tests/scene_chunk_atlas.rs`
/// can hold the pack to them.
pub static SCENE_CHUNK_WRITES: &[SceneChunkWrite] = &[
    SceneChunkWrite {
        scene: "Cutscene_CrashLaanding",
        map_id: 0x14C,
        chunks: &[],
        table: Some((0x76E58, 21)),
        checks: &[],
        via: Via::Scene,
    },
    SceneChunkWrite {
        scene: "Event_SilenceTmDoorOpening",
        map_id: 0x0F0,
        chunks: &[
            0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x5B, 0x5C, 0x5D, 0x5E, 0x5F, 0x60, 0x61,
            0x62, 0x63, 0x64, 0x65, 0x66, 0x67,
        ],
        table: None,
        checks: &[
            (
                0x6FC34,
                10,
                "c02389baba9f4a918f6700ad2da075ad1a06b0176f1d461d65948bf3e0ac6c50",
            ),
            (
                0x6FC5C,
                26,
                "2200d9c41dcea2862e7a284c3856d2ea7333d89f4bf30b7bed646036438f0374",
            ),
        ],
        via: Via::Scene,
    },
    SceneChunkWrite {
        scene: "Event_TylerGraveOpening",
        map_id: 0x120,
        chunks: &[0x47],
        table: None,
        checks: &[(
            0x6FCF4,
            4,
            "07b83c75041fc6b0815809c23614ce75544e3062ea5be6586dfdd9750a03c866",
        )],
        via: Via::Scene,
    },
    SceneChunkWrite {
        scene: "Event_VahFortMovingPlatform1",
        map_id: 0x0CA,
        chunks: &[0xC0, 0xC1, 0xC2, 0xC3, 0xCC, 0xCD],
        table: None,
        checks: &[
            (
                0x6C5EC,
                12,
                "077849545064674b12dd1d25e92d8f580395e200e772daf652f4cbe4bfa5fa72",
            ),
            (
                0x6C5F8,
                16,
                "5ef366440f5421746594d1341faab462b134896307b28d43b28d924cdf473a94",
            ),
        ],
        via: Via::Scene,
    },
    SceneChunkWrite {
        scene: "Event_VahFortMovingPlatform2",
        map_id: 0x0CA,
        chunks: &[0xC0, 0xC1, 0xCC, 0xCD],
        table: None,
        checks: &[
            (
                0x6C77C,
                12,
                "02e31a9910873d523506c48f8039bd97af9846bb1c12ec844930c8534e287686",
            ),
            (
                0x6C788,
                16,
                "cbb85ea56d0d8a9408575a56ed4cbb4357fc28ffa90ee2f21c3973b5d60a25a3",
            ),
        ],
        via: Via::Scene,
    },
    SceneChunkWrite {
        scene: "Event_WpnPlntMovingPlatform1",
        map_id: 0x0C5,
        chunks: &[0xC0, 0xC1, 0xC2, 0xC3, 0xCC, 0xCD],
        table: None,
        checks: &[
            (
                0x6C90C,
                12,
                "1acb329a78921da4e67b9ab0f79d31735234b1656bc90dda95627c7fb0adc426",
            ),
            (
                0x6C918,
                16,
                "eac1eff696e570dac66534700f87d30adad42b02d5c56b0bfbd3b8d792fba695",
            ),
        ],
        via: Via::Scene,
    },
    SceneChunkWrite {
        scene: "Event_WpnPlntMovingPlatform2",
        map_id: 0x0C5,
        chunks: &[0xC0, 0xC1, 0xC2, 0xC3, 0xCC, 0xCD],
        table: None,
        checks: &[
            (
                0x6CA9C,
                12,
                "3d2d77621f415041e9af82215bb1b7122c63c0f8e81077d37a5711ac248daa81",
            ),
            (
                0x6CAA8,
                16,
                "6192aa9c5f5a382cc3f4f24c5dcbc1f36975dd8b951ad6b66c9220ce77f50bd7",
            ),
        ],
        via: Via::Scene,
    },
    SceneChunkWrite {
        scene: "Event_WpnPlntMovingPlatform3",
        map_id: 0x0C5,
        chunks: &[0xC0, 0xC1, 0xC2, 0xC3, 0xCC, 0xCD],
        table: None,
        checks: &[
            (
                0x6CC2C,
                12,
                "db8d4c3333ad11ecb207e7325a1b7ac6b3c2adc399c8fc97b8c54d5c96cd9bdf",
            ),
            (
                0x6CC38,
                16,
                "84aed78cff4dc9369ef0b8cc5d3ba6b81ad494ac731e79254951c68b4744c947",
            ),
        ],
        via: Via::Scene,
    },
    SceneChunkWrite {
        scene: "Event_WpnPlntMovingPlatform4",
        map_id: 0x0C5,
        chunks: &[0xC0, 0xC1, 0xC2, 0xC3, 0xCC, 0xCD],
        table: None,
        checks: &[
            (
                0x6CDB8,
                12,
                "d4c45cc022a62db7f8302a45f88157176b2381b3154be12535c7ee60d07187e8",
            ),
            (
                0x6CDC4,
                16,
                "0d6e6a730d9f9e6a03b37f828f0b404e1cdff5341c0ada5885ae505e644db4f6",
            ),
        ],
        via: Via::Scene,
    },
    SceneChunkWrite {
        scene: "Event_WreckageEngine",
        map_id: 0x0B6,
        chunks: &[0xA6],
        table: None,
        checks: &[
            (
                0x6DD1A,
                4,
                "13fd8d48a8db48da0e682206bed7834ae44bb442a7791b4faa6255a2e8b8e868",
            ),
            (
                0x6DD1E,
                6,
                "1ac7ce0485d428351b85187add31504f05fec031ee8f17f483b0c02e106a7426",
            ),
            (
                0x6DD24,
                6,
                "8b6d9b6c98d951864a6de5d6d6817dcec0c3e265a87f5eb5c5d2cb03601a9128",
            ),
            (
                0x6DD2A,
                6,
                "c524c8b43acc80554fc2ed02a078ff3a177fb2a28f207293a38aaaee9a42ac76",
            ),
        ],
        via: Via::Scene,
    },
    SceneChunkWrite {
        scene: "Cutscene_ZioDefeated",
        map_id: 0x0D3,
        chunks: &[],
        // `loc_75EE0` (`lea (loc_75F34).l, a0`) and `loc_75F54`
        // (`lea (loc_75FA8).l, a0`): 10 `$FF`-terminated triples of FG chunks
        // (`$AD..=$C0`) at `(14..=16, 12)` on Nurvus B4 Part 2 (`$0D3`).
        table: Some((0x75F34, 31)),
        checks: &[
            (
                0x75EF0,
                6,
                "ca7902c73bee0c994008ae1bf8db2c1d9387c91d739fb46c7fdea8d7711613ea",
            ),
            (
                0x75F64,
                6,
                "326f157c252f6e830f91e26a334c54c221d10263ef87f4d5479050f69e1d91f9",
            ),
        ],
        via: Via::Scene,
    },
    // Guard-only rows: chunks map-load effects or overworld hooks supply.
    SceneChunkWrite {
        scene: "Event_JuzaDefeated",
        map_id: 0x87,
        chunks: &[0x16],
        table: None,
        // loc_6FBC4 stair rows; RefreshPlaneBG at $06FBA6.
        checks: &[(
            0x6fba6,
            6,
            "56a86c9c5e40f1fa732dd709176385f0a2b558ad8c166e5b999999fbd3d89edb",
        )],
        via: Via::MapEffects,
    },
    SceneChunkWrite {
        scene: "Event_MachineCenterAppearing",
        map_id: 0,
        chunks: &[0xd3],
        table: None,
        // loc_6B5C0: GetMapLayoutChunkBG($39,$5A), move.b at $06B5D4.
        checks: &[(
            0x6b5d4,
            4,
            "4ec3451ea80cd49e387961d4499ac200068c3776732b710724dd2ebda86d3c2b",
        )],
        via: Via::OverworldPatches,
    },
    SceneChunkWrite {
        scene: "Cutscene_Landale",
        map_id: 1,
        chunks: &[0x2c],
        table: None,
        // Event_DezoSpaceportAppearing; also written by load hook loc_53E98.
        checks: &[(
            0x6c15c,
            4,
            "aa78a65fd1b556e142664633478a88412cb1f2cf484a327d4d812cf46ff7fb08",
        )],
        via: Via::OverworldPatches,
    },
    SceneChunkWrite {
        scene: "Cutscene_PsycoWand",
        map_id: 0x39,
        chunks: &[0x8f, 0x90],
        table: None,
        // FG (9,5), BG (9,6): the two move.b sites.
        checks: &[
            (
                0x75810,
                4,
                "330f75404c68dc3d2197164fbf92ef153a1d1d7ba1a0c8a6069847642d487143",
            ),
            (
                0x75824,
                4,
                "7f8f3aeca8b3434992bb7e77b1642ebc6b0b6e2249adcadac9790b605fff5116",
            ),
        ],
        via: Via::MapEffects,
    },
    SceneChunkWrite {
        scene: "Cutscene_ZioDefeated",
        map_id: 0,
        chunks: &[0x3f],
        table: None,
        // Event_MotaSpaceportAppearing, loc_6B7FA, GetMapLayoutChunkBG($1A,$2D).
        checks: &[(
            0x6b80e,
            4,
            "cb617b9b39be914995f5d7fd667bc42b587c90ebb1fd630afdedcdb4153a11ac",
        )],
        via: Via::OverworldPatches,
    },
];

/// The bytes at `offset` match the pinned `(length, sha256)` (#461).
fn pinned(rom: &[u8], offset: usize, length: usize, digest: &str) -> bool {
    crate::rom::matches_pin(rom, offset, (length, digest))
}

/// `chunk_ids`: what a row writes, with every pinned byte checked.
pub fn row_chunks(rom: &[u8], row: &SceneChunkWrite) -> Result<BTreeSet<u8>, PackError> {
    for &(offset, length, digest) in row.checks {
        if !pinned(rom, offset, length, digest) {
            return refuse(format!("{}: the write at ${offset:06X} moved", row.scene));
        }
    }
    let mut found: BTreeSet<u8> = row.chunks.iter().copied().collect();
    if let Some((offset, length)) = row.table {
        let table = rom.get(offset..offset + length);
        let Some((ids, [0xFF])) = table.map(|t| t.split_at(length - 1)) else {
            return refuse(format!(
                "{}: the chunk table at ${offset:06X} is incomplete",
                row.scene
            ));
        };
        if ids.contains(&0xFF) {
            return refuse(format!(
                "{}: the chunk table at ${offset:06X} is incomplete",
                row.scene
            ));
        }
        found.extend(ids);
    }
    Ok(found)
}

/// `garuberk_door_chunks`: every chunk the four door tables write, behind
/// both guards.
pub fn garuberk_door_chunks(rom: &[u8]) -> Result<BTreeSet<u8>, PackError> {
    for (offset, length, digest) in GARUBERK_DOOR_CHECKS {
        if !pinned(rom, offset, length, digest) {
            return refuse(format!("Garuberk door guard at ${offset:06X} moved"));
        }
    }
    let mut chunks = BTreeSet::new();
    for (offset, length) in GARUBERK_DOOR_TABLES {
        let Some(table) = rom.get(offset..offset + length) else {
            return refuse(format!(
                "Garuberk door table at ${offset:06X} is incomplete"
            ));
        };
        if table[length - 1] != 0xFF || !(length - 1).is_multiple_of(3) {
            return refuse(format!(
                "Garuberk door table at ${offset:06X} is incomplete"
            ));
        }
        for row in table[..length - 1].as_chunks::<3>().0 {
            chunks.extend(&row[1..3]);
        }
    }
    Ok(chunks)
}
