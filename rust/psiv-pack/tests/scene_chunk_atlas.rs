//! Guard: every scene layout write resolves to a chunk the pack's atlas
//! carries.
//!
//! `Cutscene_CrashLanding` wrote a Raja Temple chunk the pack did not carry,
//! and the runtime refused it (`scene chunk atlas is absent`, #67);
//! `Event_TylerGraveOpening` did the same on Tyler. Both were found by a route
//! halting. The runtime resolves a `SceneOp::WriteMapChunks` against the
//! *current map's* atlas (`write_scene_map_chunks`): a raw tile with that chunk
//! id, or, on the overworlds, the composed tile a paged hook carries at the
//! same coordinate.
//!
//! These tests close the class from both ends, over the compiled registry
//! (`psiv_core::SCENES`, read by [`SceneRefs`]):
//!
//! 1. every `WriteMapChunks` has a row in [`SCENE_CHUNK_WRITES`] (scene, map,
//!    chunk, pinned bytes), so a newly transcribed write cannot go uncited;
//!    and
//! 2. every row's chunks resolve in a built pack for that map, by the rule the
//!    runtime applies. That reads `PSIV_RUNTIME_PACK`, else the repo's
//!    `runtime-pack`, and skips with a message when there is none. A pack built
//!    before a row was added fails here by design: rebuild it
//!    (`docs/DEVELOPMENT.md`).
//!
//! The Garuberk Tower's door scenes write chunk pairs at the leader's live
//! position (`WriteActorMapChunks`), so their chunks enter a map's atlas by
//! the map's interaction areas instead: every chunk the four ROM door tables
//! write ([`garuberk_door_chunks`]) goes into every tower map with a door
//! opening, and the door scenes write exactly those chunks.
//!
//! The ROM and the pack are local inputs: without them the tests that read
//! them print a note and pass. The negative controls remove a row, take a
//! chunk out of a row or a pack map's atlas, and move a pinned byte, and show
//! each failure names the scene and the chunk.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use psiv_core::{SCENE_METADATA, SCENES, SceneRefs};
use psiv_pack::maps::patches::{
    SCENE_CHUNK_WRITES, SceneChunkWrite, Via, garuberk_door_chunks, row_chunks,
};
use serde_json::{Value, json};

type Writes = BTreeMap<&'static str, Vec<(u32, u32, u16)>>;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The US image, or `None` (with a note) when the file is absent; a file that
/// is there but is not the retail image fails.
fn rom() -> Option<&'static [u8]> {
    static ROM: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    let rom = ROM.get_or_init(|| {
        let path = repo().join("Phantasy Star IV (USA).md");
        match std::fs::read(&path) {
            Ok(bytes) => Some(
                psiv_pack::Rom::verify(&path, bytes)
                    .unwrap_or_else(|error| panic!("{}: {error}", path.display()))
                    .bytes()
                    .to_vec(),
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("{}: {error}", path.display()),
        }
    });
    if rom.is_none() {
        eprintln!("local retail ROM absent: scene chunk atlas image checks skipped");
    }
    rom.as_deref()
}

/// `PSIV_RUNTIME_PACK`, else the repo's `runtime-pack`, when it holds a
/// manifest.
fn pack() -> Option<PathBuf> {
    let pack = std::env::var_os("PSIV_RUNTIME_PACK")
        .map_or_else(|| repo().join("runtime-pack"), PathBuf::from);
    if pack.join("manifest.json").is_file() {
        Some(pack)
    } else {
        eprintln!(
            "no runtime pack at {} (set PSIV_RUNTIME_PACK): pack checks skipped",
            pack.display()
        );
        None
    }
}

/// Every map record of the pack whose file name `select` takes, sorted.
fn map_records(pack: &Path, select: impl Fn(&str) -> bool) -> Vec<Value> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(pack.join("maps"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".json") && select(name))
        })
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|path| serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap())
        .collect()
}

/// Scene name -> every `(chunk x, chunk y, chunk id)` its `WriteMapChunks`
/// ops write, for every registered scene that writes one.
fn registry_writes() -> Writes {
    SCENES
        .iter()
        .filter_map(|scene| {
            let writes = SceneRefs::of(scene.ops).map_chunk_writes;
            (!writes.is_empty()).then_some((scene.name, writes))
        })
        .collect()
}

fn rows() -> Vec<&'static SceneChunkWrite> {
    SCENE_CHUNK_WRITES.iter().collect()
}

/// What a row writes, read from the image with its pins checked.
fn row_ids(rom: &[u8]) -> impl Fn(&SceneChunkWrite) -> BTreeSet<u16> {
    |row| {
        row_chunks(rom, row)
            .unwrap_or_else(|error| panic!("{}: {error}", row.scene))
            .into_iter()
            .map(u16::from)
            .collect()
    }
}

/// What a row writes, from its literal chunks alone.
fn literal_ids(row: &SceneChunkWrite) -> BTreeSet<u16> {
    row.chunks.iter().copied().map(u16::from).collect()
}

/// Registry writes with no row, naming the scene and the chunk.
fn uncited(
    writes: &Writes,
    rows: &[&SceneChunkWrite],
    ids: impl Fn(&SceneChunkWrite) -> BTreeSet<u16>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for (scene, writes) in writes {
        let covered: BTreeSet<u16> = rows
            .iter()
            .filter(|row| row.scene == *scene)
            .flat_map(|row| ids(row))
            .collect();
        for &(x, y, chunk) in writes {
            if !covered.contains(&chunk) {
                problems.push(format!(
                    "{scene} writes chunk ${chunk:02X} at ({x},{y}) and SCENE_CHUNK_WRITES has \
                     no row for it"
                ));
            }
        }
    }
    problems
}

/// The runtime's rule (`write_scene_map_chunks`): a raw tile, or a composed
/// one at a coordinate the scene writes.
fn atlas_resolves(record: &Value, chunk: u16, writes: &[(u32, u32, u16)]) -> bool {
    let tiles = record["patch_tiles"]["tiles"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    if tiles.iter().any(|tile| tile["chunk_id"] == chunk) {
        return true;
    }
    let indices: Vec<&Value> = tiles.iter().map(|tile| &tile["index"]).collect();
    record["overworld_patches"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|patch| patch["tiles"].as_array().into_iter().flatten())
        .any(|entry| {
            entry["collision_chunk_id"] == chunk
                && writes
                    .iter()
                    .any(|&(x, y, c)| c == chunk && entry["chunk_x"] == x && entry["chunk_y"] == y)
                && indices.contains(&&entry["patch_tile"])
        })
}

fn unresolved(
    writes: &Writes,
    rows: &[&SceneChunkWrite],
    ids: impl Fn(&SceneChunkWrite) -> BTreeSet<u16>,
    record_of: impl Fn(usize) -> Option<Value>,
) -> Vec<String> {
    let mut problems = Vec::new();
    for row in rows {
        let Some(written) = writes.get(row.scene) else {
            problems.push(format!(
                "{} has a SCENE_CHUNK_WRITES row but no WriteMapChunks in the registry",
                row.scene
            ));
            continue;
        };
        let Some(record) = record_of(row.map_id) else {
            problems.push(format!(
                "{}: the pack has no map ${:03X}",
                row.scene, row.map_id
            ));
            continue;
        };
        for chunk in ids(row) {
            if !atlas_resolves(&record, chunk, written) {
                problems.push(format!(
                    "{}: chunk ${chunk:02X} does not resolve in the atlas of map ${:03X} ({}); \
                     rebuild the pack",
                    row.scene,
                    row.map_id,
                    record["symbol"].as_str().unwrap_or("?")
                ));
            }
        }
    }
    problems
}

/// The pack's record for a map, by its file name `<id>_<symbol>.json`.
fn pack_record(pack: &Path) -> impl Fn(usize) -> Option<Value> {
    move |map_id| {
        let prefix = format!("{map_id:03X}_");
        map_records(pack, |name| name.starts_with(&prefix))
            .into_iter()
            .next()
    }
}

#[test]
fn the_registry_has_the_writes_the_table_expects() {
    let written: BTreeSet<&str> = registry_writes().into_keys().collect();
    let rowed: BTreeSet<&str> = SCENE_CHUNK_WRITES.iter().map(|row| row.scene).collect();
    assert_eq!(written, rowed);
}

#[test]
fn every_registry_write_has_a_cited_row() {
    let Some(rom) = rom() else { return };
    let problems = uncited(&registry_writes(), &rows(), row_ids(rom));
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn every_row_matches_the_image() {
    let Some(rom) = rom() else { return };
    for row in SCENE_CHUNK_WRITES {
        assert!(!row_ids(rom)(row).is_empty(), "{}", row.scene);
    }
}

#[test]
fn every_write_resolves_in_the_pack() {
    let Some(rom) = rom() else { return };
    let Some(pack) = pack() else { return };
    let problems = unresolved(
        &registry_writes(),
        &rows(),
        row_ids(rom),
        pack_record(&pack),
    );
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Each moving platform's start and end pairs are its row's chunks, on its
/// map: Vahal Fort F2 (`$0CA`) or Weapon Plant F1 (`$0C5`).
#[test]
fn every_platform_write_has_an_atlas_row() {
    let Some(rom) = rom() else { return };
    let writes = registry_writes();
    for (scene, map_id) in [
        ("Event_VahFortMovingPlatform1", 0x0CA),
        ("Event_VahFortMovingPlatform2", 0x0CA),
        ("Event_WpnPlntMovingPlatform1", 0x0C5),
        ("Event_WpnPlntMovingPlatform2", 0x0C5),
        ("Event_WpnPlntMovingPlatform3", 0x0C5),
        ("Event_WpnPlntMovingPlatform4", 0x0C5),
    ] {
        let written: BTreeSet<u16> = writes[scene].iter().map(|&(_, _, chunk)| chunk).collect();
        // Both pairs of both flag states.
        assert_eq!(writes[scene].len(), 8, "{scene}");
        let [row] = rows()
            .into_iter()
            .filter(|row| row.scene == scene)
            .collect::<Vec<_>>()[..]
        else {
            panic!("{scene} has one row");
        };
        assert_eq!(row_ids(rom)(row), written, "{scene}");
        assert_eq!((row.map_id, row.via), (map_id, Via::Scene), "{scene}");
    }
}

#[test]
fn a_missing_row_names_the_scene_and_the_chunk() {
    let Some(rom) = rom() else { return };
    let rows: Vec<_> = rows()
        .into_iter()
        .filter(|row| row.scene != "Event_TylerGraveOpening")
        .collect();
    assert_eq!(
        uncited(&registry_writes(), &rows, row_ids(rom)),
        [
            "Event_TylerGraveOpening writes chunk $47 at (10,12) and SCENE_CHUNK_WRITES has no \
          row for it"
        ]
    );
}

#[test]
fn a_row_missing_one_chunk_names_it() {
    let Some(rom) = rom() else { return };
    let narrowed = SceneChunkWrite {
        scene: "Cutscene_PsycoWand",
        map_id: 0x039,
        chunks: &[0x8F],
        table: None,
        checks: &[],
        via: Via::MapEffects,
    };
    let rows: Vec<_> = rows()
        .into_iter()
        .map(|row| {
            if row.scene == narrowed.scene {
                &narrowed
            } else {
                row
            }
        })
        .collect();
    let problems = uncited(&registry_writes(), &rows, row_ids(rom));
    assert_eq!(problems.len(), 1, "{problems:#?}");
    assert!(
        problems[0].starts_with("Cutscene_PsycoWand writes chunk $90"),
        "{problems:#?}"
    );
}

#[test]
fn a_pack_atlas_without_the_chunk_names_the_scene_and_the_chunk() {
    let Some(rom) = rom() else { return };
    let Some(pack) = pack() else { return };
    let rows: Vec<_> = rows()
        .into_iter()
        .filter(|row| row.scene == "Cutscene_CrashLaanding")
        .collect();
    let writes = registry_writes();
    assert_eq!(
        unresolved(&writes, &rows, row_ids(rom), pack_record(&pack)),
        Vec::<String>::new()
    );
    let mut record = pack_record(&pack)(0x14C).expect("the pack has Raja Temple");
    record["patch_tiles"]["tiles"]
        .as_array_mut()
        .unwrap()
        .retain(|tile| tile["chunk_id"] != 0x57);
    let problems = unresolved(&writes, &rows, row_ids(rom), |_| Some(record.clone()));
    assert_eq!(problems.len(), 1, "{problems:#?}");
    assert!(
        problems[0].starts_with("Cutscene_CrashLaanding: chunk $57 does not resolve"),
        "{problems:#?}"
    );
}

#[test]
fn a_moved_write_fails_the_build() {
    let Some(rom) = rom() else { return };
    let mut moved = rom.to_vec();
    moved[0x6FCF4 + 3] = 0x48; // the chunk the Tyler write stores
    let tyler = rows()
        .into_iter()
        .find(|row| row.scene == "Event_TylerGraveOpening")
        .unwrap();
    let error = row_chunks(&moved, tyler).unwrap_err().0;
    assert!(error.contains("$06FCF4 moved"), "{error}");
}

/// A synthetic scene writing two pairs per flag state, as the platform
/// builder does (`refs.rs` shows the walker reads all eight from the
/// builder's arguments).
const PAIRS: [(u32, u32, u16); 8] = [
    (1, 2, 3),
    (2, 2, 4),
    (1, 3, 5),
    (2, 3, 6),
    (1, 3, 7),
    (2, 3, 8),
    (1, 2, 9),
    (2, 2, 10),
];
const EXAMPLE: SceneChunkWrite = SceneChunkWrite {
    scene: "ExamplePlatform",
    map_id: 1,
    chunks: &[3, 4, 5, 6, 7, 8, 9, 10],
    table: None,
    checks: &[],
    via: Via::Scene,
};

#[test]
fn an_uncited_write_in_each_pair_is_named() {
    let example: Writes = [("ExamplePlatform", PAIRS.to_vec())].into();
    assert_eq!(
        uncited(&example, &[&EXAMPLE], literal_ids),
        Vec::<String>::new()
    );
    for (i, &(x, y, _)) in PAIRS.iter().enumerate() {
        let mut changed = PAIRS.to_vec();
        changed[i].2 = 99;
        let writes: Writes = [("ExamplePlatform", changed)].into();
        assert_eq!(
            uncited(&writes, &[&EXAMPLE], literal_ids),
            [format!(
                "ExamplePlatform writes chunk $63 at ({x},{y}) and SCENE_CHUNK_WRITES has no row \
                 for it"
            )]
        );
    }
}

#[test]
fn a_missing_atlas_chunk_in_each_pair_is_named() {
    let writes: Writes = [("ExamplePlatform", PAIRS.to_vec())].into();
    let tiles: Vec<Value> = EXAMPLE
        .chunks
        .iter()
        .enumerate()
        .map(|(index, chunk)| json!({"index": index, "chunk_id": chunk}))
        .collect();
    let record = json!({"symbol": "fixture", "patch_tiles": {"tiles": tiles}});
    let at = |record: &Value| {
        let record = record.clone();
        move |map_id: usize| (map_id == 1).then(|| record.clone())
    };
    assert_eq!(
        unresolved(&writes, &[&EXAMPLE], literal_ids, at(&record)),
        Vec::<String>::new()
    );
    for &missing in EXAMPLE.chunks {
        let mut changed = record.clone();
        changed["patch_tiles"]["tiles"]
            .as_array_mut()
            .unwrap()
            .retain(|tile| tile["chunk_id"] != missing);
        assert_eq!(
            unresolved(&writes, &[&EXAMPLE], literal_ids, at(&changed)),
            [format!(
                "ExamplePlatform: chunk ${missing:02X} does not resolve in the atlas of map $001 \
                 (fixture); rebuild the pack"
            )]
        );
    }
}

/// An overworld write resolves only through a composed tile at the written
/// coordinate whose atlas tile exists.
#[test]
fn a_composed_tile_resolves_only_where_the_scene_writes() {
    let record = json!({"patch_tiles": {"tiles": [{"index": 7, "chunk_id": null}]},
    "overworld_patches": [{"tiles": [
        {"collision_chunk_id": 3, "chunk_x": 1, "chunk_y": 2, "patch_tile": 7}
    ]}]});
    assert!(atlas_resolves(&record, 3, &[(1, 2, 3)]));
    for key in ["chunk_x", "chunk_y", "patch_tile", "collision_chunk_id"] {
        let mut broken = record.clone();
        broken["overworld_patches"][0]["tiles"][0][key] = json!(99);
        assert!(!atlas_resolves(&broken, 3, &[(1, 2, 3)]), "{key}");
    }
}

/// `"<map>: chunk $NN"` for each door chunk a tower map with a door opening
/// (`$35`, `$36`) lacks.
fn missing_in_pack(pack: &Path, chunks: &BTreeSet<u8>, changed: Option<&Value>) -> Vec<String> {
    let towers = map_records(pack, |name| {
        name.len() > 4
            && name.starts_with("19")
            && matches!(name.as_bytes()[2], b'9' | b'A'..=b'F')
            && name[3..].starts_with("_GaruberkTower")
    });
    let mut problems = Vec::new();
    for record in towers {
        let record = changed
            .filter(|changed| changed["id"] == record["id"])
            .unwrap_or(&record);
        let doors = record["interaction_areas"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|area| area["event_index"] == 0x35 || area["event_index"] == 0x36);
        if !doors {
            continue;
        }
        let atlas: BTreeSet<u64> = record["patch_tiles"]["tiles"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|tile| tile["chunk_id"].as_u64())
            .collect();
        for &chunk in chunks {
            if !atlas.contains(&u64::from(chunk)) {
                problems.push(format!(
                    "{}: chunk ${chunk:02X}",
                    record["symbol"].as_str().unwrap_or("?")
                ));
            }
        }
    }
    problems
}

#[test]
fn the_door_tables_write_the_fifteen_door_chunks() {
    let Some(rom) = rom() else { return };
    assert_eq!(
        garuberk_door_chunks(rom).unwrap(),
        (0x30..0x3F).collect::<BTreeSet<u8>>()
    );
}

#[test]
fn every_door_scene_chunk_is_a_table_chunk() {
    let Some(rom) = rom() else { return };
    let table: BTreeSet<u16> = garuberk_door_chunks(rom)
        .unwrap()
        .into_iter()
        .map(u16::from)
        .collect();
    let written: BTreeSet<u16> = SCENE_METADATA
        .iter()
        .filter(|meta| meta.module == "garuberk_events")
        .flat_map(|meta| SceneRefs::of(meta.scene.ops).actor_chunk_writes)
        .map(|(_, _, _, chunk)| chunk)
        .collect();
    assert_eq!(&written - &table, BTreeSet::new());
    assert_eq!(written, table, "the four scenes walk every row");
}

#[test]
fn every_tower_map_carries_the_door_chunks() {
    let Some(rom) = rom() else { return };
    let Some(pack) = pack() else { return };
    let problems = missing_in_pack(&pack, &garuberk_door_chunks(rom).unwrap(), None);
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn a_moved_door_guard_or_a_short_table_fails_the_build() {
    let Some(rom) = rom() else { return };
    let mut guard = rom.to_vec();
    guard[0x6F478 + 3] = 0x39; // cmpi.b #$39 instead of the closed door $38
    assert!(
        garuberk_door_chunks(&guard)
            .unwrap_err()
            .0
            .contains("guard")
    );
    let mut short = rom.to_vec();
    short[0x6F714 + 15] = 0x03; // the closing table loses its $FF
    assert!(
        garuberk_door_chunks(&short)
            .unwrap_err()
            .0
            .contains("incomplete")
    );
}

#[test]
fn a_tower_map_without_a_door_chunk_is_named() {
    let Some(rom) = rom() else { return };
    let Some(pack) = pack() else { return };
    let mut record = map_records(&pack, |name| name == "19A_GaruberkTower_Part2.json")
        .pop()
        .expect("the pack has Garuberk Tower part 2");
    let tiles = record["patch_tiles"]["tiles"].as_array_mut().unwrap();
    assert!(tiles.iter().any(|tile| tile["chunk_id"] == 0x3C));
    tiles.retain(|tile| tile["chunk_id"] != 0x3C);
    assert_eq!(
        missing_in_pack(&pack, &garuberk_door_chunks(rom).unwrap(), Some(&record)),
        ["GaruberkTower_Part2: chunk $3C"]
    );
}
