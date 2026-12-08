//! `travel.json`, HINAS and RYUKA destinations, `FieldRoutine_PlaceName`'s
//! entry records and the teleport windows' strings: the port of
//! [retired travel](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/travel.py) (#216, slice 5), which cites each table and string.
//!
//! The file is `psiv_data::TravelData`. What the game doesn't read (each row's
//! `rom_offset`, a place id) has no typed home yet and is laid over it.

mod world_map;

use std::path::Path;

use psiv_data::{
    DungeonDestination, PlaceEntry, RomHash, TRAVEL_FORMAT_VERSION, TownDestination,
    TravelMessages, WorldMapAsset,
};
use serde::Serialize;

use crate::text::{decode_name, split_terminated};
use crate::{PackError, Rom};

#[derive(Debug, Serialize)]
pub struct TownOut {
    #[serde(flatten)]
    item: TownDestination,
    place_id: u8,
    rom_offset: usize,
}

#[derive(Debug, Serialize)]
pub struct DungeonOut {
    #[serde(flatten)]
    item: DungeonDestination,
    rom_offset: usize,
}

#[derive(Debug, Serialize)]
pub struct EntryOut {
    #[serde(flatten)]
    item: PlaceEntry,
    place_id: u8,
    rom_offset: usize,
}

#[derive(Debug, Serialize)]
pub struct TravelOut {
    format_version: u32,
    kind: &'static str,
    rom_sha256: RomHash,
    towns: Vec<TownOut>,
    dungeons: Vec<DungeonOut>,
    entries: Vec<EntryOut>,
    messages: TravelMessages,
    world_maps: Vec<WorldMapAsset>,
}

/// World, table, count. The Motavia loop reads 16 entries although only 13
/// precede the Dezolis table: its three aliases stay, rather than invented towns.
const TOWN_TABLES: [(u8, usize, usize); 3] = [(0, 0x6115A, 16), (1, 0x611C2, 9), (2, 0x6120A, 1)];
const DUNGEON_TABLE: usize = 0x61212;
const DUNGEON_COUNT: usize = 34;
const ENTRY_TABLE: usize = 0x664BC;
const ENTRY_COUNT: usize = 62;
const NAME_BLOCK: std::ops::Range<usize> = 0x2AB8A2..0x2ABA70;
/// The town list's label and the three teleport lines, as `MESSAGES`.
const TOWNS_LABEL: usize = 0x2AA892;
const TELEPORTED: usize = 0x2AA896;
const CANNOT_BE_USED: usize = 0x2AA8BC;
const NOT_ENOUGH_TP: usize = 0x2AA8D2;
/// `TP_TILES`: the window font's two-tile TP, outside the window charset.
const TP_TILES: [(u8, char); 2] = [(0x7A, 'T'), (0x79, 'P')];
const MESSAGE_LIMIT: usize = 64;
const LINE_BREAK: u8 = 0xFC;
const TERMINATOR: u8 = 0xFE;
const GUARDS: [(usize, usize, &str); 6] = [
    (
        0x6115A,
        8,
        "d114f889145607fa007cbbad120072993b3a0dcbc8b5026abe1f4efffd2b0ed8",
    ),
    (
        0x611C2,
        8,
        "d345cd83b9f9116377a116dbf998c6648e44579a2c9c49a6ce1a203d083b3401",
    ),
    (
        0x6120A,
        8,
        "635b6a3cf6b55009f55d2356aeb405f78f0a345da7094836a490098e2ab71222",
    ),
    (
        0x61322,
        8,
        "202bc0f1709a8f18bccfecf71ec360fa038bb979e1881a85d745810d97411d7b",
    ),
    (
        ENTRY_TABLE,
        12,
        "6fe647e31316f6f7d17a9fdd78f6c37351ab33b35add37fc896eaca198a444c9",
    ),
    (
        ENTRY_TABLE + ENTRY_COUNT * 6,
        2,
        "ca2fd00fa001190744c15c317643ab092e7048ce086a243e2be9437c898de1bb",
    ),
];

fn word(raw: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([raw[at], raw[at + 1]])
}

/// `decode_message`: one `$FE`-terminated window string, `$FC` a newline.
pub fn decode_message(rom: &[u8], offset: usize) -> Result<String, PackError> {
    let window = rom
        .get(offset..(offset + MESSAGE_LIMIT).min(rom.len()))
        .unwrap_or(&[]);
    let end = window
        .iter()
        .position(|&byte| byte == TERMINATOR)
        .ok_or_else(|| {
            PackError(format!(
                "no window string terminator within {MESSAGE_LIMIT} bytes of {offset:#x}"
            ))
        })?;
    let mut text = String::new();
    for &byte in &window[..end] {
        if byte == LINE_BREAK {
            text.push('\n');
        } else if let Some(&(_, letter)) = TP_TILES.iter().find(|(tile, _)| *tile == byte) {
            text.push(letter);
        } else {
            text.push_str(&decode_name(&[byte], "window")?);
        }
    }
    Ok(text)
}

fn row(rom: &[u8], offset: usize, size: usize) -> Result<&[u8], PackError> {
    rom.get(offset..offset + size)
        .ok_or_else(|| PackError(format!("a travel row at {offset:#x} runs past the ROM")))
}

/// `extract_travel`, typed with research offsets alongside each destination.
pub fn extract_travel(rom: &[u8], stamp: &str) -> Result<TravelOut, PackError> {
    for (offset, length, digest) in GUARDS {
        if !crate::rom::matches_pin(rom, offset, (length, digest)) {
            return Err(PackError(format!(
                "travel table guard failed at {offset:#x}"
            )));
        }
    }
    let block = rom
        .get(NAME_BLOCK)
        .ok_or_else(|| PackError("the place names run past the ROM".into()))?;
    let names = split_terminated(block, 0xFE)?
        .into_iter()
        .map(|(_, raw)| decode_name(raw, "window").map_err(PackError::from))
        .collect::<Result<Vec<String>, PackError>>()?;
    let name = |place: u8| -> Result<String, PackError> {
        names
            .get(usize::from(place))
            .cloned()
            .ok_or_else(|| PackError(format!("place {place} is past the {} names", names.len())))
    };

    let mut towns = Vec::new();
    for (world, base, count) in TOWN_TABLES {
        for index in 0..count {
            let offset = base + index * 8;
            let raw = row(rom, offset, 8)?;
            let town_flag = match world {
                0 => index as u16,
                1 => 16 + index as u16,
                _ => 25,
            };
            towns.push(TownOut {
                item: TownDestination {
                    world,
                    index: index as u8,
                    town_flag,
                    name: name(raw[0])?,
                    previous_map: word(raw, 2),
                    x: word(raw, 4),
                    y: word(raw, 6),
                },
                place_id: raw[0],
                rom_offset: offset,
            });
        }
    }
    let mut dungeons = Vec::new();
    for index in 0..DUNGEON_COUNT {
        let offset = DUNGEON_TABLE + index * 8;
        let raw = row(rom, offset, 8)?;
        dungeons.push(DungeonOut {
            item: DungeonDestination {
                index: index as u8,
                map: word(raw, 0),
                x: word(raw, 2),
                y: word(raw, 4),
                facing: raw[6],
                alignment: raw[7],
            },
            rom_offset: offset,
        });
    }
    let mut entries = Vec::new();
    for index in 0..ENTRY_COUNT {
        let offset = ENTRY_TABLE + index * 6;
        let raw = row(rom, offset, 6)?;
        entries.push(EntryOut {
            item: PlaceEntry {
                map: word(raw, 0),
                previous_map: word(raw, 2),
                name: name(raw[4])?,
                selector: raw[5],
            },
            place_id: raw[4],
            rom_offset: offset,
        });
    }
    let rom_sha256: RomHash = serde_json::from_value(stamp.into())
        .map_err(|error| PackError(format!("the ROM's hash doesn't read: {error}")))?;
    let messages = TravelMessages {
        towns_label: decode_message(rom, TOWNS_LABEL)?,
        teleported: decode_message(rom, TELEPORTED)?,
        cannot_be_used: decode_message(rom, CANNOT_BE_USED)?,
        not_enough_tp: decode_message(rom, NOT_ENOUGH_TP)?,
    };
    Ok(TravelOut {
        format_version: TRAVEL_FORMAT_VERSION,
        kind: "field_travel",
        rom_sha256,
        towns,
        dungeons,
        entries,
        messages,
        world_maps: Vec::new(),
    })
}

/// The section.
pub fn build(rom: &Rom, root: &Path) -> Result<crate::json::Json, PackError> {
    let mut file = extract_travel(rom.bytes(), rom.sha256())?;
    file.world_maps = world_map::extract_and_write(rom.bytes(), rom.decodes(), root)?;
    let sha = crate::write_typed(root, "travel.json", &file)?;
    Ok(crate::file_part("travel", "travel.json", sha))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rom_without_the_tables_is_refused_at_the_first_guard() {
        let error = extract_travel(&[0; 16], "").unwrap_err();
        assert!(error.0.contains("guard failed at 0x6115a"), "{}", error.0);
    }

    /// Ported from [retired test_travel](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/tests/test_travel.py) (#216): what the retail tables hold.
    #[test]
    fn retail_destinations_entries_and_messages() {
        use crate::test_support::{retail_rom, text_pin};
        use psiv_testkit::scratch_dir;
        let Some(rom) = retail_rom("travel retail test") else {
            return;
        };
        let root = scratch_dir("travel");
        build(&rom, &root).unwrap();
        let file = std::fs::read_to_string(root.join("travel.json")).unwrap();
        let travel: serde_json::Value = serde_json::from_str(&file).unwrap();
        let (towns, dungeons, entries) = (
            travel["towns"].as_array().unwrap(),
            travel["dungeons"].as_array().unwrap(),
            travel["entries"].as_array().unwrap(),
        );
        // Destinations keep the cartridge's eight-pixel units.
        assert_eq!((towns.len(), dungeons.len(), entries.len()), (26, 34, 62));
        let first = &towns[0];
        assert_eq!(
            text_pin(first["name"].as_str().unwrap()),
            (
                5,
                "50d77b542949db99856840dda8ea1ec26ddde9e7fae35421270bfd60e9d3c192".to_owned()
            )
        );
        assert_eq!(
            (&first["previous_map"], &first["x"], &first["y"]),
            (&0x10.into(), &0x5C.into(), &0x11E.into())
        );
        assert_eq!(towns[13]["rom_offset"], towns[16]["rom_offset"], "an alias");
        assert_eq!(
            (&towns[25]["town_flag"], &towns[25]["world"]),
            (&25.into(), &2.into())
        );
        assert_eq!(
            (&dungeons[5]["map"], &dungeons[11]["map"]),
            (&0x42.into(), &0x12.into())
        );
        // The maze entrances choose opposite Hinas returns.
        let mazes: Vec<(u64, u64, u64)> = entries
            .iter()
            .filter(|e| e["place_id"] == 7)
            .map(|e| {
                let n = |k: &str| e[k].as_u64().unwrap();
                (n("map"), n("previous_map"), n("selector"))
            })
            .collect();
        assert_eq!(mazes, [(0x9B, 0xD8, 0x83), (0xA1, 0xD9, 0x84)]);
        assert_eq!(
            (&dungeons[3]["x"], &dungeons[3]["y"]),
            (&0x100.into(), &0xF2.into())
        );
        assert_eq!(
            (&dungeons[4]["x"], &dungeons[4]["y"]),
            (&0x128.into(), &0xBA.into())
        );
        // The messages: a three-cell label, a two-line ready message, and
        // one-line refusals.
        let messages = &travel["messages"];
        let text = |key: &str| messages[key].as_str().unwrap().to_owned();
        assert_eq!(messages.as_object().unwrap().len(), 4);
        assert_eq!(text("towns_label").chars().count(), 3);
        let ready = text("teleported");
        assert_eq!(ready.split('\n').count(), 2);
        assert!(ready.split('\n').all(|line| !line.is_empty()));
        for key in ["cannot_be_used", "not_enough_tp"] {
            assert!(!text(key).contains('\n'), "{key}");
        }
        // The refusal ends with the `$7A $79` tile pair and its mark, read
        // through extraction: pinned by digest.
        let refusal: Vec<char> = text("not_enough_tp").chars().collect();
        let suffix: String = refusal[refusal.len() - 3..].iter().collect();
        assert_eq!(
            text_pin(&suffix),
            (
                3,
                "8715cfd48721bf9ec11ab678ede8488c5b4dab1445a37f1c93729a42994214a3".to_owned()
            )
        );
        // A table the guard does not recognise builds nothing.
        let mut wrong = rom.bytes().to_vec();
        wrong[0x6115A] = 99;
        assert!(
            extract_travel(&wrong, "")
                .unwrap_err()
                .0
                .contains("travel table guard")
        );
    }

    #[test]
    fn a_window_string_reads_its_line_breaks_and_tp_tiles() {
        // `A` `$FC` `b` `$7A` `$79` `!`, then the terminator and a byte past it.
        let mut rom = vec![0u8; 8];
        rom.extend([0x01, 0xFC, 0x3A, 0x7A, 0x79, 0x32, 0xFE, 0x01]);
        assert_eq!(decode_message(&rom, 8).unwrap(), "A\nbTP!");
        // A byte the window charset lacks is refused, not guessed.
        rom[10] = 0x7B;
        assert!(decode_message(&rom, 8).is_err());
        // So is a string with no terminator in reach.
        let unterminated = vec![0x01u8; MESSAGE_LIMIT + 8];
        let error = decode_message(&unterminated, 0).unwrap_err();
        assert!(
            error.0.contains("no window string terminator"),
            "{}",
            error.0
        );
        assert!(decode_message(&[0x01], 4).is_err());
    }
}
