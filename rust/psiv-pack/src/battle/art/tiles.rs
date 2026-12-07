//! The port of [retired battle_tile_art](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/battle_tile_art.py): the battle's command-window
//! and damage-number tiles, Nemesis streams the pack carries as CRAM-index
//! rows for the renderer to colour. That module cites the loaders.

use crate::PackError;
use crate::decode::Decodes;
use crate::json::Json;

/// `COMMAND_UI_STREAMS`: name, ROM offset, tile count, first VRAM tile.
const COMMAND_UI_STREAMS: [(&str, usize, usize, usize); 2] = [
    ("icons", 0x27D860, 30, 0x15E),
    ("cursor", 0x27DA70, 8, 0x17C),
];
/// `DAMAGE_DIGIT_STREAM`.
const DAMAGE_DIGIT_STREAM: (&str, usize, usize, usize) = ("digits", 0x27D778, 28, 0x5E4);
/// `loc_7634` copies fifteen words from `loc_76A4` into CRAM line 3.
const COMMAND_UI_PALETTE: usize = 0x76A4;
const COMMAND_UI_PALETTE_WORDS: usize = 15;
/// The stream `loc_740E` decompresses to tile `$196` (VRAM `$32C0`) when
/// `Vehicle_Index` is set, in place of `loc_7382`'s two: the mounted window
/// frame, cursor and frame-merged mark tiles.
const MOUNTED_WINDOW_STREAM: (&str, usize, usize, usize) = ("mounted_window", 0x27D152, 9, 0x196);
/// `loc_7634`'s mounted line-2 write, `move.l #$046008A0,
/// (Palette_Table_Buffer+$5C).w`: the ROM offset of the instruction, which is
/// read back before its immediate is believed.
const MOUNTED_LINE_2_SITE: usize = 0x769A;
/// `move.l #imm, (xxx).w`.
const MOVE_L_IMMEDIATE_TO_SHORT: u16 = 0x21FC;
/// `Palette_Table_Buffer+$5C`: CRAM line 2, index 14, as a short address.
const LINE_2_INDEX_14: u16 = 0xFB5C;

/// One tile's eight rows, one hex digit per pixel, as the VDP reads 4bpp.
pub(super) fn rows(tile: &[u8]) -> Vec<String> {
    tile.chunks(4)
        .map(|row| {
            row.iter()
                .map(|byte| format!("{:X}{:X}", byte >> 4, byte & 15))
                .collect()
        })
        .collect()
}

/// `_stream_tiles`: a stream's description and its tiles.
fn stream_tiles(
    decodes: &Decodes,
    (name, offset, count, first): (&str, usize, usize, usize),
) -> Result<(Json, Vec<Json>), PackError> {
    let (data, consumed) = decodes.nemesis(offset)?;
    if data.len() != count * 32 {
        return Err(PackError(format!(
            "battle art stream {name} at ${offset:X} holds {} tiles, expected {count}",
            data.len() / 32
        )));
    }
    let stream = Json::object()
        .with("name", name)
        .with("rom_offset", format!("0x{offset:X}"))
        .with("compressed_bytes", consumed)
        .with("tile_count", count)
        .with("first_vram_tile", first);
    let tiles = data
        .chunks(32)
        .enumerate()
        .map(|(index, tile)| {
            Json::object()
                .with("vram_tile", first + index)
                .with("rows", rows(tile))
        })
        .collect();
    Ok((stream, tiles))
}

/// `build_command_ui`.
pub fn command_ui(rom: &[u8], decodes: &Decodes) -> Result<Json, PackError> {
    let mut streams = Vec::new();
    let mut tiles = Vec::new();
    for spec in COMMAND_UI_STREAMS {
        let (stream, more) = stream_tiles(decodes, spec)?;
        streams.push(stream);
        tiles.extend(more);
    }
    let palette: Vec<u16> = rom
        .get(COMMAND_UI_PALETTE..COMMAND_UI_PALETTE + 2 * COMMAND_UI_PALETTE_WORDS)
        .ok_or_else(|| PackError("command art palette at $76A4 runs past the ROM".into()))?
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_be_bytes(*pair))
        .collect();
    Ok(Json::object()
        .with("kind", "battle_command_ui_art")
        .with(
            "source",
            "loc_7382 (ps4.asm:10978): NemDecomp to VRAM $2BC0 and $2F80",
        )
        .with("palette_line_3", palette)
        .with("streams", streams)
        .with("tile_count", tiles.len())
        .with("tiles", tiles)
        .with("mounted_window", mounted_window(rom, decodes)?)
        .with(
            "vehicle_panels",
            super::vehicle_panels::vehicle_panels(rom, decodes)?,
        ))
}

/// The mounted window tiles and `loc_7634`'s mounted line-2 fill and ink.
fn mounted_window(rom: &[u8], decodes: &Decodes) -> Result<Json, PackError> {
    let (stream, tiles) = stream_tiles(decodes, MOUNTED_WINDOW_STREAM)?;
    let (fill, ink) = mounted_line_2(rom)?;
    Ok(Json::object()
        .with(
            "source",
            "loc_740E (ps4.asm:11017): NemDecomp to VRAM $32C0 when Vehicle_Index is set; \
             loc_7634 (ps4.asm:11246): line 2 indices 14 and 15",
        )
        .with("stream", stream)
        .with("line_2_fill", fill)
        .with("line_2_ink", ink)
        .with("tiles", tiles))
}

/// The two words `loc_7634` writes to CRAM line 2 indices 14 and 15 while
/// mounted, read from the instruction at [`MOUNTED_LINE_2_SITE`] once its
/// opcode and destination are the ones the disassembly names.
fn mounted_line_2(rom: &[u8]) -> Result<(u16, u16), PackError> {
    let word = |at: usize| crate::m68k::w(rom, at);
    let at = MOUNTED_LINE_2_SITE;
    let (opcode, fill, ink, destination) = (word(at)?, word(at + 2)?, word(at + 4)?, word(at + 6)?);
    if opcode != MOVE_L_IMMEDIATE_TO_SHORT || destination != LINE_2_INDEX_14 {
        return Err(PackError(format!(
            "0x{at:06X}: expected `move.l #imm,(Palette_Table_Buffer+$5C).w` but found opcode \
             0x{opcode:04X} destination 0x{destination:04X}"
        )));
    }
    Ok((fill, ink))
}

/// `build_damage_digits`.
pub fn damage_digits(decodes: &Decodes) -> Result<Json, PackError> {
    let (stream, tiles) = stream_tiles(decodes, DAMAGE_DIGIT_STREAM)?;
    Ok(Json::object()
        .with("kind", "battle_damage_digit_art")
        .with("source", "ps4.asm:10007-10009: NemDecomp to VRAM $BC80")
        .with("streams", vec![stream])
        .with("tile_count", tiles.len())
        .with("tiles", tiles))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mounted_line_2_words_are_read_only_from_their_instruction() {
        let mut rom = vec![0u8; MOUNTED_LINE_2_SITE + 8];
        rom[MOUNTED_LINE_2_SITE..]
            .copy_from_slice(&[0x21, 0xFC, 0x04, 0x60, 0x08, 0xA0, 0xFB, 0x5C]);
        assert_eq!(mounted_line_2(&rom).unwrap(), (0x0460, 0x08A0));
        rom[MOUNTED_LINE_2_SITE + 7] = 0x5E;
        assert!(mounted_line_2(&rom).is_err(), "another destination");
        rom[MOUNTED_LINE_2_SITE + 7] = 0x5C;
        rom[MOUNTED_LINE_2_SITE + 1] = 0xFD;
        assert!(mounted_line_2(&rom).is_err(), "another opcode");
        assert!(
            mounted_line_2(&rom[..MOUNTED_LINE_2_SITE + 6]).is_err(),
            "past the ROM"
        );
    }

    #[test]
    fn a_tile_row_is_its_pixels_high_nibble_first() {
        let mut tile = [0u8; 32];
        tile[0] = 0x1F;
        tile[3] = 0xA0;
        tile[31] = 0x05;
        let rows = rows(&tile);
        assert_eq!(rows.len(), 8);
        assert_eq!(rows[0], "1F0000A0");
        assert_eq!(rows[7], "00000005");
    }
}
