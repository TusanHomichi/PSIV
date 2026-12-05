//! `presentation/`: the port of [retired presentation_pack](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/presentation_pack.py), whose
//! docs give the reasons (#216, slice 7f): every scene panel `Panel_Create`
//! can draw, the opening narration's background, the palettes scenes read,
//! the `LoadArt` previews, the objects scenes build, the shopkeeper
//! portrait, and `panels.json`, which records them all. `panels.json` is the
//! one pack file Python writes unsorted, so it keeps the dict order.

mod credits;
pub mod load_work;
mod objects;

/// The compiled scene registry, for the scene tools that link only this
/// crate (`psiv-scene-loads scene-scope`).
pub use psiv_core::{FlightLeg, SCENE_METADATA, SceneMeta, SceneRefs};

use std::collections::HashMap;
use std::path::Path;

use crate::decode::Decodes;
use crate::json::Json;
use crate::rom::hex6;
use crate::sprites::objects::facing_table_extents;
use crate::{PackError, Rom, gfx, png};

const ROM_PANEL_TABLE: usize = 0x07B000;
const PANEL_RECORD_SIZE: usize = 0x1E;
const FORMAT: &str = "psiv-scene-presentation-v2";
const SCREEN_WIDTH: usize = 320;
const SCREEN_HEIGHT: usize = 224;

/// `PANEL_BANK_BASES`: the record table for each 64-id bank; bank 3
/// (`PanelData_Part4`) has no records.
const PANEL_BANK_BASES: [Option<usize>; 7] = [
    Some(0x07B000),
    Some(0x09F940),
    Some(0x2B0000),
    None,
    Some(0x2B9010),
    Some(0x2D6750),
    Some(0x2EECD0),
];

/// `DIALOGUE_ACTION_PANEL_IDS`: every panel a retail dialogue action names.
const DIALOGUE_ACTION_PANEL_IDS: [u16; 163] = [
    0x000, 0x001, 0x002, 0x003, 0x004, 0x005, 0x006, 0x007, 0x008, 0x009, 0x00A, 0x00B, 0x00C,
    0x00D, 0x00E, 0x00F, 0x010, 0x011, 0x012, 0x013, 0x014, 0x015, 0x016, 0x017, 0x018, 0x019,
    0x023, 0x024, 0x027, 0x028, 0x029, 0x02A, 0x02B, 0x02C, 0x02D, 0x02E, 0x02F, 0x030, 0x031,
    0x032, 0x035, 0x036, 0x037, 0x038, 0x039, 0x03A, 0x03D, 0x03E, 0x03F, 0x041, 0x043, 0x044,
    0x045, 0x046, 0x047, 0x048, 0x049, 0x04B, 0x04C, 0x04D, 0x04E, 0x04F, 0x050, 0x053, 0x054,
    0x055, 0x058, 0x059, 0x05C, 0x068, 0x06B, 0x06E, 0x06F, 0x071, 0x072, 0x077, 0x078, 0x079,
    0x07B, 0x07F, 0x081, 0x082, 0x083, 0x084, 0x085, 0x089, 0x08A, 0x08C, 0x08D, 0x08F, 0x090,
    0x091, 0x094, 0x095, 0x096, 0x097, 0x09A, 0x09C, 0x09D, 0x09F, 0x0A1, 0x0A2, 0x0A3, 0x0A6,
    0x0A7, 0x100, 0x101, 0x102, 0x103, 0x104, 0x105, 0x106, 0x108, 0x109, 0x10B, 0x10C, 0x111,
    0x112, 0x113, 0x114, 0x115, 0x117, 0x119, 0x11C, 0x11D, 0x11E, 0x11F, 0x120, 0x121, 0x122,
    0x123, 0x124, 0x126, 0x127, 0x128, 0x12A, 0x137, 0x138, 0x13C, 0x141, 0x142, 0x143, 0x144,
    0x145, 0x146, 0x15B, 0x15C, 0x15E, 0x172, 0x174, 0x176, 0x178, 0x17A, 0x17B, 0x17D, 0x17F,
    0x180, 0x181, 0x183, 0x184, 0x185, 0x186, 0x18D,
];

/// The opening narration's art, mapping and palette.
const OPENING_ART: usize = 0x1C_F1F2;
const OPENING_MAPPING: usize = 0x1D_25BE;
const OPENING_PALETTE: usize = 0x1D_2A3C;

/// `SCENE_PICTURE_RECORDS`: a picture a scene draws on plane A itself,
/// not through `Panel_Create`; the Python list documents the steps.
struct ScenePicture {
    scenes: &'static [&'static str],
    art: usize,
    art_tile: u16,
    mapping: usize,
    columns: usize,
    rows: usize,
    screen_x: usize,
    screen_y: usize,
    palette: usize,
}

const SCENE_PICTURES: [ScenePicture; 2] = [
    ScenePicture {
        scenes: &["Event_MeetingLeRoof", "Cutscene_LeRoofAgain"],
        art: 0x1D_B2C8,
        art_tile: 0x0260,
        mapping: 0x1D_DE0A,
        columns: 40,
        rows: 28,
        screen_x: 0,
        screen_y: 0,
        palette: 0x1D_E258,
    },
    // `Cutscene_ProfoundDarkness` (`ps4.asm:157903-157915`): 16x16 cells drawn
    // into `Plane_A_Buffer + $198` (`$FFFF8198` = row 3, col 12 -> `(96, 24)`)
    // on CRAM line 3 (`Pal_TheEdgePart9 + $40` = `$18EFC4`).
    ScenePicture {
        scenes: &["Cutscene_ProfoundDarkness"],
        art: 0x1D_D566,
        art_tile: 0x620E,
        mapping: 0x1D_E03A,
        columns: 16,
        rows: 16,
        screen_x: 96,
        screen_y: 24,
        palette: 0x18_EFC4,
    },
];

/// `PALETTE_REQUESTS`: palette words a scene reads from the ROM, by address
/// and word count; the Python list cites each one's reader.
const PALETTE_REQUESTS: [(usize, usize); 25] = [
    (0x1D_2A3C, 64),
    (0x1D_E0B8, 16),
    (0x06_E908, 14),
    (0x07_339A, 9),
    (0x29_754E, 17),
    (0x29_756E, 17),
    (0x29_758E, 17),
    (0x09_F2BC, 64),
    (0x29_6300, 17),
    (0x07_82DA, 54),
    (0x06_EE16, 21),
    (0x2E_EA04, 16),
    (0x07_30FC, 16),
    (0x1D_E0D8, 16),
    (0x1D_E0F8, 16),
    (0x1D_E118, 16),
    (0x1D_E138, 16),
    (0x06_4550, 12), // loc_64550: six longword pointers, never compiled values
    (0x1D_E258, 16),
    (0x07_0626, 9),
    (0x07_0672, 22),
    (0x18_711A, 32),
    (0x05_2848, 14),
    (0x07_A274, 22),
    (0x07_A2A0, 10),
];

fn refuse<T>(message: String) -> Result<T, PackError> {
    Err(PackError(message))
}

/// Every panel id decoded into the presentation pack, sorted and distinct:
/// dialogue `$F2 LoadPanel` actions plus every `SceneOp::PanelCreate` in the
/// scene registry (`psiv_core::SCENES`, #413).
pub fn panel_ids() -> Vec<u16> {
    let mut ids: Vec<u16> = DIALOGUE_ACTION_PANEL_IDS
        .into_iter()
        .chain(psiv_core::panel_create_ids(psiv_core::SCENES))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// `panel_record_offset`.
fn panel_record_offset(id: u16) -> Result<usize, PackError> {
    let bank = usize::from(id >> 6);
    match PANEL_BANK_BASES.get(bank) {
        None => refuse(format!("panel id 0x{id:X} is outside the retail table")),
        Some(None) => refuse(format!(
            "panel id 0x{id:X} is in retail PanelData_Part4, which has no records"
        )),
        Some(Some(base)) => Ok(base + usize::from(id & 0x3F) * PANEL_RECORD_SIZE),
    }
}

fn slice<'a>(rom: &'a [u8], at: usize, len: usize, what: &str) -> Result<&'a [u8], PackError> {
    rom.get(at..at + len)
        .ok_or_else(|| PackError(format!("{what} at 0x{at:06X} runs past the ROM")))
}

/// `_palette`: sixteen colours.
fn palette16(rom: &[u8], at: usize) -> Result<Vec<[u8; 3]>, PackError> {
    Ok(gfx::palette_rgb(&gfx::decode_palette(slice(
        rom, at, 32, "palette",
    )?)?))
}

/// One drawn panel layer: its size, its CRAM indices and its colours.
struct Layer {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
    colours: Vec<[u8; 3]>,
}

/// `_layer_pixels`: one plane of a panel. A mapping that stops a row short
/// (retail panel 0x14E's plane B) leaves that row at the VDP's clear value.
fn layer(
    rom: &[u8],
    decodes: &Decodes,
    art: &[[u8; 64]],
    mapping: usize,
    base_tile: u16,
    (columns, rows): (usize, usize),
    palette: usize,
) -> Result<Layer, PackError> {
    let expected = columns * rows;
    let (words, _) = decodes.enigma(mapping, base_tile, Some(expected))?;
    if words.len() > expected || !words.len().is_multiple_of(columns) {
        return refuse(format!(
            "mapping at 0x{mapping:06X} decoded {} words, expected {columns}x{rows}",
            words.len()
        ));
    }
    let (width, height, pixels) =
        gfx::compose(&words, columns, art, usize::from(base_tile & 0x07FF))?;
    let mut layer = Layer {
        width,
        height,
        pixels,
        colours: palette16(rom, palette)?,
    };
    layer.clear_rows_below(rows);
    Ok(layer)
}

impl Layer {
    /// `Panel_Create` leaves the cell rows a mapping never reached at the
    /// VDP's clear value, which draws nothing.
    fn clear_rows_below(&mut self, rows: usize) {
        let missing = rows.saturating_sub(self.height / 8);
        let width = self.width;
        let pixels = &mut self.pixels;
        pixels.resize(pixels.len() + width * missing * 8, 0);
        self.height += missing * 8;
    }
}

fn be(record: &[u8], at: usize, size: usize) -> usize {
    record[at..at + size]
        .iter()
        .fold(0, |acc, &b| (acc << 8) | usize::from(b))
}

/// `decode_panel`: one panel drawn on the 320x224 screen, plane A over
/// plane B, and its record.
fn panel(
    rom: &[u8],
    decodes: &Decodes,
    root: &Path,
    id: u16,
) -> Result<(Json, PanelPalettes), PackError> {
    let offset = panel_record_offset(id)?;
    let record = slice(
        rom,
        offset,
        PANEL_RECORD_SIZE,
        &format!("panel 0x{id:02X} record"),
    )?;
    let destination = be(record, 0, 2);
    let art_address = be(record, 2, 4);
    let (columns, rows, x, y) = (
        usize::from(record[6]),
        usize::from(record[7]),
        usize::from(record[8]),
        usize::from(record[9]),
    );
    let art_a = be(record, 10, 2) as u16;
    let palette_a = be(record, 12, 4);
    let mapping_a = be(record, 16, 4);
    let art_b = be(record, 20, 2) as u16;
    let palette_b = be(record, 22, 4);
    let mapping_b = be(record, 26, 4);

    let (raw, consumed) = decodes.nemesis(art_address)?;
    let tiles = gfx::decode_tiles(&raw)?;
    let a = layer(
        rom,
        decodes,
        &tiles,
        mapping_a,
        art_a,
        (columns, rows),
        palette_a,
    )?;
    if (a.width, a.height) != (columns * 8, rows * 8) {
        return refuse("Panel A dimensions disagree with its record".into());
    }
    let b = if art_b != 0xFFFF && mapping_b != 0 {
        let b = layer(
            rom,
            decodes,
            &tiles,
            mapping_b,
            art_b,
            (columns, rows),
            palette_b,
        )?;
        if (b.width, b.height) != (a.width, a.height) {
            return refuse("Panel B dimensions disagree with Panel A".into());
        }
        Some(b)
    } else {
        None
    };

    // Index 0 is transparent; A takes 1..16 and B 17..32, B behind A.
    let mut palette = vec![[0u8; 3]];
    palette.extend(&a.colours);
    if let Some(b) = &b {
        palette.extend(&b.colours);
    }
    palette.resize(33.max(palette.len()), [0, 0, 0]);
    let mut pixels = vec![0u8; SCREEN_WIDTH * SCREEN_HEIGHT];
    let mut blit = |layer: &Layer, base: u8| {
        for row in 0..layer.height {
            let sy = y * 8 + row;
            if sy >= SCREEN_HEIGHT {
                continue;
            }
            for col in 0..layer.width {
                let sx = x * 8 + col;
                if sx >= SCREEN_WIDTH {
                    continue;
                }
                let value = layer.pixels[row * layer.width + col] & 0x0F;
                if value != 0 {
                    pixels[sy * SCREEN_WIDTH + sx] = base + value;
                }
            }
        }
    };
    if let Some(b) = &b {
        blit(b, 17);
    }
    blit(&a, 1);
    let name = format!("panel_{id:02x}.png");
    let image = png::encode_indexed(
        SCREEN_WIDTH as u32,
        SCREEN_HEIGHT as u32,
        &pixels,
        &palette,
        &[0],
    )?;
    crate::write_file(root, &format!("presentation/panels/{name}"), &image)?;
    let has_b = art_b != 0xFFFF;
    let palettes = PanelPalettes {
        a: (art_a != 0xFFFF).then_some(palette_a),
        b: has_b.then_some(palette_b),
    };
    let record = Json::object()
        .with("id", id)
        .with("png", format!("presentation/panels/{name}"))
        .with("record_offset", hex6(offset))
        .with("art_address", hex6(art_address))
        .with("art_consumed", consumed)
        .with("destination_tile", destination)
        .with("columns", columns)
        .with("rows", rows)
        .with("x_cells", x)
        .with("y_cells", y)
        .with("art_tile_a", art_a)
        .with("palette_a", hex6(palette_a))
        .with("mapping_a", hex6(mapping_a))
        .with("art_tile_b", art_b)
        .with("palette_b", has_b.then(|| hex6(palette_b)))
        .with("mapping_b", has_b.then(|| hex6(mapping_b)))
        .with("decoded_size", vec![a.width, a.height]);
    Ok((record, palettes))
}

/// `decode_opening_background`.
fn opening(rom: &[u8], decodes: &Decodes, root: &Path) -> Result<Json, PackError> {
    let (raw, art_consumed) = decodes.nemesis(OPENING_ART)?;
    let tiles = gfx::decode_tiles(&raw)?;
    let (words, mapping_consumed) = decodes.enigma(OPENING_MAPPING, 0x2010, Some(40 * 16))?;
    if words.len() != 40 * 16 {
        return refuse(format!(
            "opening mapping decoded {} words, expected 640",
            words.len()
        ));
    }
    let (width, height, pixels) = gfx::compose(&words, 40, &tiles, 0x10)?;
    let colours = gfx::palette_rgb(&gfx::decode_palette(slice(
        rom,
        OPENING_PALETTE,
        128,
        "opening palette",
    )?)?);
    let image = png::encode_indexed(width as u32, height as u32, &pixels, &colours, &[0])?;
    crate::write_file(root, "presentation/opening_background.png", &image)?;
    Ok(Json::object()
        .with("art", hex6(OPENING_ART))
        .with("art_consumed", art_consumed)
        .with("mapping", hex6(OPENING_MAPPING))
        .with("mapping_consumed", mapping_consumed)
        .with("palette", hex6(OPENING_PALETTE))
        .with("size", vec![width, height])
        .with("screen_y", 40u8))
}

/// `decode_scene_picture`: the picture's cells in CRAM slots, opaque (index 0
/// is the backdrop), its line's colours baked in, and its record.
fn scene_picture(
    rom: &[u8],
    decodes: &Decodes,
    root: &Path,
    spec: &ScenePicture,
) -> Result<Json, PackError> {
    let (raw, art_consumed) = decodes.nemesis(spec.art)?;
    let tiles = gfx::decode_tiles(&raw)?;
    let cells = spec.columns * spec.rows;
    let (words, mapping_consumed) = decodes.enigma(spec.mapping, spec.art_tile, Some(cells))?;
    if words.len() != cells {
        return refuse(format!(
            "scene picture 0x{:06X} decoded {} words, expected {}x{}",
            spec.mapping,
            words.len(),
            spec.columns,
            spec.rows
        ));
    }
    let (width, height, pixels) = gfx::compose(
        &words,
        spec.columns,
        &tiles,
        usize::from(spec.art_tile & 0x07FF),
    )?;
    let line = usize::from((spec.art_tile >> 13) & 3);
    let mut colours = vec![[0u8; 3]; 64];
    let pal = palette16(rom, spec.palette)?;
    colours[line * 16..line * 16 + 16].copy_from_slice(&pal);
    let name = format!(
        "presentation/scene_pictures/picture_{:06x}.png",
        spec.mapping
    );
    let image = png::encode_indexed(width as u32, height as u32, &pixels, &colours, &[])?;
    crate::write_file(root, &name, &image)?;
    Ok(Json::object()
        .with("scenes", spec.scenes.to_vec())
        .with("source_rom_addr", hex6(spec.mapping))
        .with("png", name)
        .with("art", hex6(spec.art))
        .with("art_consumed", art_consumed)
        .with("art_tile", spec.art_tile)
        .with("mapping_consumed", mapping_consumed)
        .with("columns", spec.columns)
        .with("rows", spec.rows)
        .with("screen_x", spec.screen_x)
        .with("screen_y", spec.screen_y)
        .with("palette", hex6(spec.palette))
        .with("size", vec![width, height]))
}

/// `panel_palette_requests`: each distinct sixteen-word palette
/// `Panel_Draw` copies for a layer it draws (art tile not `$FFFF`), in
/// address order, leaving out what `PALETTE_REQUESTS` names.
fn panel_palette_requests(panels: &[PanelPalettes]) -> Vec<(usize, usize)> {
    let mut found: Vec<usize> = panels
        .iter()
        .flat_map(|panel| [panel.a, panel.b])
        .flatten()
        .filter(|address| !PALETTE_REQUESTS.iter().any(|(named, _)| named == address))
        .collect();
    found.sort_unstable();
    found.dedup();
    found.into_iter().map(|address| (address, 16)).collect()
}

/// `decode_palette_requests`.
fn palettes(rom: &[u8], panels: &[PanelPalettes]) -> Result<Vec<Json>, PackError> {
    let table = slice(rom, 0x06_4550, 24, "flight palette table")?;
    let worlds = table
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| (u32::from_be_bytes(*bytes) as usize, 16));
    let mut seen = std::collections::BTreeSet::new();
    PALETTE_REQUESTS
        .into_iter()
        .chain(worlds)
        .chain(panel_palette_requests(panels))
        .filter(|(address, _)| seen.insert(*address))
        .map(|(address, words)| {
            let raw = slice(rom, address, words * 2, "palette")?;
            Ok(Json::object()
                .with("rom_addr", hex6(address))
                .with("words", words)
                .with("raw_hex", png::hex(raw)))
        })
        .collect()
}

/// The panels' palettes, for the shared palette list.
struct PanelPalettes {
    a: Option<usize>,
    b: Option<usize>,
}

/// Everything `emit_presentation` writes, `panels.json` last.
pub fn build(rom: &Rom, root: &Path) -> Result<Json, PackError> {
    let credits = credits::build(rom, root)?;
    let data = rom.bytes();
    let mut panels = Vec::new();
    let mut drawn = Vec::new();
    for id in panel_ids() {
        let (record, palettes) = panel(data, rom.decodes(), root, id)?;
        panels.push(record);
        drawn.push(palettes);
    }
    let opening = opening(data, rom.decodes(), root)?;
    let routines = rom.field_object_routines()?;
    let extents = facing_table_extents(routines);
    let inputs = objects::Inputs {
        decodes: rom.decodes(),
        maps: rom.maps()?,
        routines: routines
            .iter()
            .map(|routine| (routine.object_id(), routine.clone()))
            .collect::<HashMap<_, _>>(),
        extents,
    };
    let load_art = objects::load_art(data, root, &inputs)?;
    let temporary = objects::temporary_objects(data, root, &inputs)?;
    let portraits = vec![objects::portrait(data, rom.decodes(), root)?];
    let pictures = SCENE_PICTURES
        .iter()
        .map(|spec| scene_picture(data, rom.decodes(), root, spec))
        .collect::<Result<Vec<_>, _>>()?;
    let banks: Vec<Json> = PANEL_BANK_BASES
        .iter()
        .enumerate()
        .filter_map(|(bank, base)| {
            base.map(|base| {
                Json::object()
                    .with("first_id", format!("0x{:03X}", bank * 0x40))
                    .with("last_id", format!("0x{:03X}", bank * 0x40 + 0x3F))
                    .with("record_table", hex6(base))
            })
        })
        .collect();
    let palette_records = palettes(data, &drawn)?;
    let part = Json::object()
        .with("record_table", hex6(ROM_PANEL_TABLE))
        .with("record_size", PANEL_RECORD_SIZE)
        .with("panels", panels.len())
        .with("palettes", palette_records.len())
        .with("load_art", load_art.len())
        .with("temporary_objects", temporary.len())
        .with("portraits", portraits.len())
        .with("credits", credits);
    let coverage = Json::object()
        .with("panel_records", panels.len())
        .with("load_art_records", load_art.len())
        .with("temporary_object_keys", temporary.len())
        .with("generic_portraits", portraits.len())
        .with("scene_pictures", pictures.len());
    let manifest = Json::object()
        .with("format", FORMAT)
        .with("source_rom_sha256", crate::rom::EXPECTED_SHA256)
        .with("record_table", hex6(ROM_PANEL_TABLE))
        .with("record_size", PANEL_RECORD_SIZE)
        .with("record_banks", banks)
        .with("screen", vec![SCREEN_WIDTH, SCREEN_HEIGHT])
        .with("opening_background", opening)
        .with("palettes", palette_records)
        .with("panels", panels)
        .with("load_art", load_art)
        .with("temporary_objects", temporary)
        .with("portraits", portraits)
        .with("scene_pictures", pictures)
        .with("coverage", coverage.clone());
    let mut text = crate::json::dumps(&manifest, false);
    text.push('\n');
    crate::write_file(root, "presentation/panels.json", text.as_bytes())?;
    // The manifest records what was emitted; panels.json holds the rest.
    Ok(Json::object().with("presentation", part.with("coverage", coverage)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogue_action_panel_set_matches_every_emitted_reference() {
        let Some(e) = crate::dialogue::retirement::emission() else {
            return;
        };
        let trees = e.document("trees");
        let mut used = std::collections::BTreeSet::new();
        for tree in trees["trees"].as_array().unwrap() {
            for entry in tree["entries"].as_array().unwrap() {
                for segment in entry["segments"].as_array().unwrap() {
                    if segment["action"] == "load_panel" {
                        used.insert(u16::try_from(segment["panel"].as_u64().unwrap()).unwrap());
                    }
                }
            }
        }
        assert_eq!(used, DIALOGUE_ACTION_PANEL_IDS.into_iter().collect());
    }

    #[test]
    fn panel_ids_are_sorted_distinct_and_banked() {
        let ids = panel_ids();
        assert!(ids.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(ids.len(), 310);
        assert!(
            [0x40, 0x73, 0x10D, 0x129, 0x18B, 0x18F, 0x190]
                .iter()
                .all(|id| ids.contains(id))
        );
        assert_eq!(
            panel_record_offset(0x41).unwrap(),
            0x09F940 + PANEL_RECORD_SIZE
        );
        assert!(panel_record_offset(0xC0).unwrap_err().0.contains("Part4"));
        assert!(panel_record_offset(0x1C0).is_err());
    }

    #[test]
    fn every_registry_panel_create_id_is_covered_and_missing_ids_are_reported() {
        let decoded = panel_ids();
        assert_eq!(
            psiv_core::missing_panel_ids(psiv_core::SCENES, &decoded),
            Vec::<(&str, u16)>::new()
        );
        // Negative control: a scene referencing an undecoded panel id is reported
        // with its scene name and id.
        let synthetic = [psiv_core::Scene {
            event: psiv_core::EventIndex(0x00FF),
            name: "Synthetic_MissingPanel",
            ops: &[psiv_core::SceneOp::PanelCreate { id: 0x01BF }],
        }];
        assert_eq!(
            psiv_core::missing_panel_ids(&synthetic, &decoded),
            vec![("Synthetic_MissingPanel", 0x01BF)]
        );
    }

    #[test]
    fn a_short_mapping_leaves_its_missing_rows_clear() {
        let mut layer = Layer {
            width: 16,
            height: 8,
            pixels: vec![5; 16 * 8],
            colours: Vec::new(),
        };
        layer.clear_rows_below(3);
        assert_eq!((layer.width, layer.height), (16, 24));
        assert!(layer.pixels[..16 * 8].iter().all(|&p| p == 5));
        assert!(layer.pixels[16 * 8..].iter().all(|&p| p == 0));
        assert_eq!(layer.pixels.len(), 16 * 24);
        layer.clear_rows_below(3);
        assert_eq!(layer.height, 24, "a full layer is left as it is");
    }

    #[test]
    fn panel_palettes_are_listed_once_in_address_order_after_the_named_ones() {
        let named = PALETTE_REQUESTS[1].0;
        let drawn = [
            PanelPalettes {
                a: Some(0x300),
                b: Some(0x100),
            },
            PanelPalettes {
                a: Some(0x100),
                b: None,
            },
            PanelPalettes {
                a: Some(named),
                b: Some(0x200),
            },
        ];
        assert_eq!(
            panel_palette_requests(&drawn),
            [(0x100, 16), (0x200, 16), (0x300, 16)]
        );
    }

    fn assert_packed_worlds(rom: &[u8]) {
        let records = palettes(rom, &[]).unwrap();
        let raw = |at: usize| {
            records
                .iter()
                .find(|record| record.get("rom_addr") == Some(&Json::Str(hex6(at))))
                .unwrap()
                .get("raw_hex")
                .unwrap()
        };
        assert_eq!(
            raw(0x064550),
            &Json::Str(png::hex(&rom[0x064550..0x064568]))
        );
        for bytes in rom[0x064550..0x064568].as_chunks::<4>().0 {
            let at = u32::from_be_bytes(*bytes) as usize;
            assert_eq!(raw(at), &Json::Str(png::hex(&rom[at..at + 32])));
        }
    }

    #[test]
    fn world_palettes_follow_the_rom_table_and_refuse_a_dangling_pointer() {
        let mut rom = vec![0; 0x300000];
        for world in 0..6 {
            // Synthetic scrambled rows; no retail table values in the test.
            let address = 0x1000 + (world * 5 % 6) * 0x200;
            let slot = 0x064550 + world * 4;
            rom[slot..slot + 4].copy_from_slice(&(address as u32).to_be_bytes());
            rom[address..address + 32].fill(world as u8 + 1);
        }
        assert_packed_worlds(&rom);
        let past_end = rom.len() as u32;
        rom[0x064550..0x064554].copy_from_slice(&past_end.to_be_bytes());
        assert!(
            palettes(&rom, &[]).is_err(),
            "out-of-image palette must fail"
        );
    }

    #[test]
    fn us_world_table_and_targets_are_packed_without_compiled_rows() {
        let path = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../Phantasy Star IV (USA).md"
        ));
        if !path.is_file() {
            eprintln!("local US image absent; world-palette extraction check skipped");
            return;
        }
        let rom = Rom::read(path).unwrap();
        assert_packed_worlds(rom.bytes());
    }
}

#[cfg(test)]
mod retirement;
