//! The mounted machine's panel: what `loc_740E` (`ps4.asm:11017`) draws
//! where the party bodies and status strip go on foot.
//!
//! For `Vehicle_Index` `v` it reads the pair at `loc_748A + 8 * (v - 1)`
//! (`lea loc_748A-8(pc), a1` then `lsl.w #3`, `ps4.asm:11024-11027`): a
//! Nemesis stream it decompresses to VRAM tile `$19F`, and an Enigma map it
//! decodes with base word `$E19F` and copies, 40 cells by 13, to `$FFFF8780`,
//! plane row 15 column 0 (`ps4.asm:11032-11040`). The immediates that shape
//! the result are read from their instructions once the opcodes are the ones
//! the disassembly names. `loc_27D152`'s window tiles, loaded just before, are
//! `command_ui.json`'s `mounted_window`; `loc_27D04E`'s sixteen tiles at
//! `$186` are the mounted sprite cursors' (`BattleObj_EnemyTargetCursor`), not
//! the panel's, and no panel word draws them.

use crate::PackError;
use crate::decode::{Decodes, enigma};
use crate::json::Json;
use crate::m68k;

use super::tiles::rows;

/// `loc_748A`: the art and map pointers, two longs a vehicle from 1.
const PANEL_TABLE: usize = 0x748A;
/// The `Vehicle_Index` values the table has a pair for.
const VEHICLES: [u16; 3] = [1, 2, 3];
/// `move.l #$73E00000, (a6)`: the art's VRAM write command.
const ART_COMMAND_SITE: usize = 0x7440;
const MOVE_L_IMMEDIATE_TO_A6: u16 = 0x2CBC;
/// `move.w #$E19F, d0`: the map's base word.
const BASE_WORD_SITE: usize = 0x744E;
const MOVE_W_IMMEDIATE_TO_D0: u16 = 0x303C;
/// `lea ($FFFF8780).w, a1`, `moveq #$28, d1`, `moveq #$D, d2`: where
/// `PlaneMapToRAM` copies the map, and its width and height.
const PLANE_SITE: usize = 0x7464;
const LEA_SHORT_TO_A1: u16 = 0x43F8;
const MOVEQ_TO_D1: u16 = 0x7200;
const MOVEQ_TO_D2: u16 = 0x7400;
/// Plane row 15, column 0 of the battle's plane-A buffer at `$FFFF8000`
/// (64 cells, `$80` bytes, a row): where the renderer draws the map.
const PANEL_PLANE_CELL: u16 = 0x8780;

/// The shape `loc_740E`'s instructions give every panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shape {
    first_tile: u16,
    base_word: u16,
    width: usize,
    height: usize,
}

/// `loc_740E`'s immediates, each read once its opcode is checked.
fn shape(rom: &[u8]) -> Result<Shape, PackError> {
    let word = |at: usize| m68k::w(rom, at);
    m68k::expect(
        rom,
        ART_COMMAND_SITE,
        MOVE_L_IMMEDIATE_TO_A6,
        "move.l #imm,(a6)",
    )?;
    let command = m68k::l(rom, ART_COMMAND_SITE + 2)?;
    // A VRAM write: CD1-0 in bits 31-30, CD5-2 in bits 7-4, A15-14 in 1-0.
    let address = ((command >> 16) & 0x3FFF) | ((command & 3) << 14);
    if command & 0xC000_00F0 != 0x4000_0000 || address % 32 != 0 {
        return Err(PackError(format!(
            "0x{ART_COMMAND_SITE:06X}: ${command:08X} is not a tile-aligned VRAM write"
        )));
    }
    m68k::expect(
        rom,
        BASE_WORD_SITE,
        MOVE_W_IMMEDIATE_TO_D0,
        "move.w #imm,d0",
    )?;
    m68k::expect(rom, PLANE_SITE, LEA_SHORT_TO_A1, "lea (xxx).w,a1")?;
    let destination = word(PLANE_SITE + 2)?;
    let (width, height) = (word(PLANE_SITE + 4)?, word(PLANE_SITE + 6)?);
    if destination != PANEL_PLANE_CELL
        || width & 0xFF00 != MOVEQ_TO_D1
        || height & 0xFF00 != MOVEQ_TO_D2
    {
        return Err(PackError(format!(
            "0x{PLANE_SITE:06X}: expected `lea ($FFFF{PANEL_PLANE_CELL:04X}).w,a1; moveq \
             #w,d1; moveq #h,d2` but found ${destination:04X} ${width:04X} ${height:04X}"
        )));
    }
    Ok(Shape {
        first_tile: u16::try_from(address / 32).expect("a 16-bit VRAM address"),
        base_word: word(BASE_WORD_SITE + 2)?,
        width: usize::from(width & 0xFF),
        height: usize::from(height & 0xFF),
    })
}

/// One vehicle's panel: its art's tiles and the plane words, checked to draw
/// only that art.
fn panel(rom: &[u8], decodes: &Decodes, shape: Shape, vehicle: u16) -> Result<Json, PackError> {
    let entry = PANEL_TABLE + 8 * usize::from(vehicle - 1);
    let art_at = m68k::l(rom, entry)? as usize;
    let map_at = m68k::l(rom, entry + 4)? as usize;
    let (art, art_bytes) = decodes.nemesis(art_at)?;
    if art.is_empty() || art.len() % 32 != 0 {
        return Err(PackError(format!(
            "vehicle {vehicle} panel art at ${art_at:X} is {} bytes, not whole tiles",
            art.len()
        )));
    }
    let count = art.len() / 32;
    let last = usize::from(shape.first_tile) + count - 1;
    let (words, map_bytes) = enigma::decompress(rom, map_at, shape.base_word, None)?;
    if words.len() != shape.width * shape.height {
        return Err(PackError(format!(
            "vehicle {vehicle} panel map at ${map_at:X} holds {} words, not {}x{}",
            words.len(),
            shape.width,
            shape.height
        )));
    }
    if let Some(word) = words
        .iter()
        .find(|word| !(usize::from(shape.first_tile)..=last).contains(&usize::from(*word & 0x7FF)))
    {
        return Err(PackError(format!(
            "vehicle {vehicle} panel map at ${map_at:X} draws ${word:04X}, outside its art \
             ${:X}..${last:X}",
            shape.first_tile
        )));
    }
    let tiles: Vec<Json> = art
        .chunks(32)
        .enumerate()
        .map(|(index, tile)| {
            Json::object()
                .with("vram_tile", usize::from(shape.first_tile) + index)
                .with("rows", rows(tile))
        })
        .collect();
    let tilemap: Vec<Vec<u16>> = words.chunks(shape.width).map(<[u16]>::to_vec).collect();
    Ok(Json::object()
        .with("vehicle_index", vehicle)
        .with(
            "art",
            Json::object()
                .with("rom_offset", format!("0x{art_at:X}"))
                .with("compressed_bytes", art_bytes)
                .with("tile_count", count)
                .with("first_vram_tile", shape.first_tile),
        )
        .with(
            "map",
            Json::object()
                .with("rom_offset", format!("0x{map_at:X}"))
                .with("compressed_bytes", map_bytes)
                .with("base_word", shape.base_word),
        )
        .with("tiles", tiles)
        .with("tilemap", tilemap))
}

/// Every vehicle's panel, in `Vehicle_Index` order.
pub(super) fn vehicle_panels(rom: &[u8], decodes: &Decodes) -> Result<Vec<Json>, PackError> {
    let shape = shape(rom)?;
    VEHICLES
        .into_iter()
        .map(|vehicle| panel(rom, decodes, shape, vehicle))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `loc_740E`'s three instruction sites, with the immediates the US
    /// cartridge holds.
    fn sites() -> Vec<u8> {
        let mut rom = vec![0u8; PLANE_SITE + 8];
        rom[ART_COMMAND_SITE..ART_COMMAND_SITE + 6]
            .copy_from_slice(&[0x2C, 0xBC, 0x73, 0xE0, 0x00, 0x00]);
        rom[BASE_WORD_SITE..BASE_WORD_SITE + 4].copy_from_slice(&[0x30, 0x3C, 0xE1, 0x9F]);
        rom[PLANE_SITE..PLANE_SITE + 8]
            .copy_from_slice(&[0x43, 0xF8, 0x87, 0x80, 0x72, 0x28, 0x74, 0x0D]);
        rom
    }

    #[test]
    fn the_panel_shape_is_read_only_from_its_instructions() {
        let rom = sites();
        assert_eq!(
            shape(&rom).unwrap(),
            Shape {
                first_tile: 0x19F,
                base_word: 0xE19F,
                width: 40,
                height: 13,
            }
        );
        let broken = |at: usize, byte: u8, what: &str| {
            let mut rom = sites();
            rom[at] = byte;
            assert!(shape(&rom).is_err(), "{what}");
        };
        broken(
            ART_COMMAND_SITE + 1,
            0xBD,
            "another opcode for the art command",
        );
        broken(ART_COMMAND_SITE + 2, 0xB3, "a read, not a write");
        broken(ART_COMMAND_SITE + 3, 0xE8, "an address inside a tile");
        broken(BASE_WORD_SITE + 1, 0x3D, "another opcode for the base word");
        broken(PLANE_SITE + 1, 0xF9, "another opcode for the plane cell");
        broken(PLANE_SITE + 3, 0x00, "another plane cell");
        broken(PLANE_SITE + 4, 0x70, "the width into d0");
        broken(PLANE_SITE + 6, 0x76, "the height into d3");
        assert!(shape(&rom[..PLANE_SITE + 6]).is_err(), "past the ROM");
    }
}
