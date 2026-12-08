//! CRAM colours: what a palette word looks like on screen, and the indexed
//! PNGs a renderer draws from the live palette.
//!
//! The ramps are GPGX's RGB565 output levels, measured in
//! `docs/field/COLOR_PIPELINE.md`; the pack, the
//! field shell and the battle shell all read them from here.
//! [`index_png`] is the one way an indexed pack PNG becomes a texture whose
//! red channel is the pixel's palette index, so a renderer looks a colour up in
//! the runtime's CRAM (`psiv_runtime::Runtime::cram`) instead of drawing the
//! colours baked into the file.

/// Red's eight levels, by the three bits `----bbb-ggg-rrr-` gives it.
pub const RAMP_R: [u8; 8] = [0, 32, 65, 98, 139, 172, 205, 238];
/// Green's eight levels.
pub const RAMP_G: [u8; 8] = [0, 32, 68, 101, 137, 170, 206, 238];
/// Blue's eight levels.
pub const RAMP_B: [u8; 8] = [0, 32, 65, 98, 139, 172, 205, 238];

/// The colour a CRAM word shows; bits outside `$0EEE` are not read.
#[must_use]
pub fn cram_rgb(word: u16) -> [u8; 3] {
    [
        RAMP_R[usize::from((word >> 1) & 7)],
        RAMP_G[usize::from((word >> 5) & 7)],
        RAMP_B[usize::from((word >> 9) & 7)],
    ]
}

/// The CRAM word for a colour on the cartridge's measured ramps.
#[must_use]
pub fn cram_word([r, g, b]: [u8; 3]) -> Option<u16> {
    let level = |ramp: &[u8; 8], value| ramp.iter().position(|&entry| entry == value);
    Some(
        ((level(&RAMP_B, b)? as u16) << 9)
            | ((level(&RAMP_G, g)? as u16) << 5)
            | ((level(&RAMP_R, r)? as u16) << 1),
    )
}

const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const COLOR_TYPE_INDEXED: u8 = 3;

/// Whether `data` is a PNG whose `IHDR` declares a non-indexed colour type
/// (grayscale or truecolour, with or without alpha) rather than palette-indexed.
///
/// Mod replacement PNGs saved as ordinary RGB/RGBA files match this predicate
/// and fall back to their baked colours instead of being treated as corrupt
/// indexed art.
#[must_use]
pub fn is_baked_png(data: &[u8]) -> bool {
    data.starts_with(SIGNATURE)
        && data.get(12..16) == Some(b"IHDR")
        && matches!(data.get(25), Some(0 | 2 | 4 | 6))
}

/// The CRC-32 a PNG chunk carries over its type and payload.
fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for part in parts {
        for &byte in *part {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    0xEDB8_8320 ^ (crc >> 1)
                } else {
                    crc >> 1
                };
            }
        }
    }
    !crc
}

fn rewrite_plte(
    data: &[u8],
    build: impl FnOnce(usize) -> Result<Vec<u8>, String>,
) -> Result<Vec<u8>, String> {
    if !data.starts_with(SIGNATURE) {
        return Err("palette-index input is not a PNG".into());
    }
    let mut out = Vec::with_capacity(data.len());
    out.extend_from_slice(SIGNATURE);
    let mut at = SIGNATURE.len();
    let mut build = Some(build);
    while at < data.len() {
        let truncated = || "palette-index input is truncated".to_owned();
        let head: [u8; 4] = data
            .get(at..at + 4)
            .and_then(|bytes| bytes.try_into().ok())
            .ok_or_else(truncated)?;
        let size = u32::from_be_bytes(head) as usize;
        // Length, type, data and CRC; a length near `usize::MAX` must read as
        // a truncated file, not wrap round to a short slice.
        let end = at
            .checked_add(size)
            .and_then(|end| end.checked_add(12))
            .ok_or_else(truncated)?;
        let whole = data.get(at..end).ok_or_else(truncated)?;
        let kind = &whole[4..8];
        if kind == b"IHDR" && whole.get(17) != Some(&COLOR_TYPE_INDEXED) {
            return Err("palette-index input must be an indexed PNG".into());
        }
        if kind == b"PLTE" {
            // One to 256 three-byte entries (PNG spec, 11.2.3): anything else
            // has no index for some byte, or an index past a byte.
            if size == 0 || size > 768 || !size.is_multiple_of(3) {
                return Err(format!(
                    "palette-index input's PLTE is {size} bytes; it must hold 1 to 256 \
                     three-byte entries"
                ));
            }
            let Some(make) = build.take() else {
                return Err("palette-index input has multiple PLTE chunks".into());
            };
            let palette = make(size)?;
            out.extend_from_slice(&(palette.len() as u32).to_be_bytes());
            out.extend_from_slice(b"PLTE");
            out.extend_from_slice(&palette);
            out.extend_from_slice(&crc32(&[b"PLTE", &palette]).to_be_bytes());
        } else {
            out.extend_from_slice(whole);
        }
        at = end;
    }
    if build.is_some() {
        return Err("palette-index input has no palette".into());
    }
    Ok(out)
}

/// An indexed PNG with its palette replaced by `(index, 0, 0)`, its IDAT,
/// dimensions and transparency kept. Decoded, each pixel's red channel is its
/// palette index and its alpha the file's transparency, so the renderer reads
/// the index rather than guessing a slot from an RGB value two slots can share.
///
/// # Errors
///
/// A file that is not a PNG, is truncated, is not indexed (colour type 3) or
/// has no palette.
pub fn index_png(data: &[u8]) -> Result<Vec<u8>, String> {
    rewrite_plte(data, |size| {
        Ok((0..size / 3).flat_map(|i| [i as u8, 0, 0]).collect())
    })
}

/// An indexed PNG with its `PLTE` replaced by `palette` (must match the
/// existing palette length), keeping `IHDR`, `tRNS`, `IDAT`, and `IEND`
/// intact without re-deflating image rows.
///
/// # Errors
///
/// A file that is not a PNG, is truncated, is not indexed (colour type 3),
/// has no palette, or has a different palette size than `palette`.
pub fn replace_palette(data: &[u8], palette: &[[u8; 3]]) -> Result<Vec<u8>, String> {
    rewrite_plte(data, |size| {
        if size != 3 * palette.len() {
            return Err(format!(
                "a palette of {} colours cannot replace one of {}",
                palette.len(),
                size / 3
            ));
        }
        Ok(palette.as_flattened().to_vec())
    })
}

/// Which CRAM slot each palette index of an indexed pack PNG draws from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexLayout {
    /// A sprite sheet: index `i` of 0-15 is word `i` of CRAM line `line`;
    /// index 0 is the VDP's transparent colour.
    Line(u8),
    /// A scene panel ([retired presentation_pack](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/presentation_pack.py), `emit_panel`): index
    /// 0 transparent, 1-16 layer A's colours 0-15 on line `a`, 17-32 layer
    /// B's on line `b`. A layer's line is its art tile's palette select, bits
    /// 13-14.
    Panel {
        /// Layer A's line.
        a: u8,
        /// Layer B's line.
        b: u8,
    },
    /// A whole plane drawn as the VDP shows it ([retired presentation_pack](https://github.com/TusanHomichi/PSIV/blob/902868b517fd6b8eb0aee15b5dd500623cc7954c/psiv_tools/presentation_pack.py),
    /// `decode_scene_picture`): index `i` of 0-63 is CRAM slot `i`, line
    /// `i / 16`, and every index is opaque. A pattern's colour 0 is index 0,
    /// the backdrop (register 7 `$8700`: CRAM word 0), since the plane under
    /// it is cleared.
    Plane,
}

impl IndexLayout {
    /// The CRAM slot `index` draws, or `None` for a transparent index.
    #[must_use]
    pub fn slot(self, index: u8) -> Option<usize> {
        let line = |line: u8, colour: u8| usize::from(line & 3) * 16 + usize::from(colour);
        match self {
            Self::Line(_) if index == 0 || index > 15 => None,
            Self::Line(l) => Some(line(l, index)),
            Self::Panel { a, .. } if (1..=16).contains(&index) => Some(line(a, index - 1)),
            Self::Panel { b, .. } if (17..=32).contains(&index) => Some(line(b, index - 17)),
            Self::Panel { .. } => None,
            Self::Plane => (index < 64).then_some(usize::from(index)),
        }
    }

    /// The palette select of an art tile word (`ccc` of `pccv hnnn nnnn nnnn`).
    #[must_use]
    pub const fn art_tile_line(art_tile: u16) -> u8 {
        ((art_tile >> 13) & 3) as u8
    }
}

/// RGBA pixels for an image of palette indices drawn from `cram`: each index
/// goes through `slot_of` to a CRAM word, and an index it maps to `None`, or a
/// pixel whose alpha is zero, stays transparent. `indices` and `alpha` are one
/// byte per pixel.
#[must_use]
pub fn recolor(
    indices: &[u8],
    alpha: &[u8],
    slot_of: impl Fn(u8) -> Option<usize>,
    cram: &[u16],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(indices.len() * 4);
    for (&index, &a) in indices.iter().zip(alpha) {
        match slot_of(index).and_then(|slot| cram.get(slot)) {
            Some(&word) if a != 0 => {
                let [r, g, b] = cram_rgb(word);
                out.extend_from_slice(&[r, g, b, a]);
            }
            _ => out.extend_from_slice(&[0, 0, 0, 0]),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A two-pixel indexed PNG with palette `(9,9,9) (200,10,10)`, index 0
    /// transparent, stored uncompressed (zlib stored block).
    fn tiny_indexed() -> Vec<u8> {
        indexed_with_palette(&[9, 9, 9, 200, 10, 10])
    }

    /// [`tiny_indexed`] with `plte` as its `PLTE` payload.
    fn indexed_with_palette(plte: &[u8]) -> Vec<u8> {
        fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
            out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(payload);
            out.extend_from_slice(&crc32(&[kind, payload]).to_be_bytes());
        }
        let mut out = SIGNATURE.to_vec();
        chunk(&mut out, b"IHDR", &[0, 0, 0, 2, 0, 0, 0, 1, 8, 3, 0, 0, 0]);
        chunk(&mut out, b"PLTE", plte);
        chunk(&mut out, b"tRNS", &[0]);
        // filter 0, pixels 0 and 1; adler32 of [0, 0, 1] is 0x00040002.
        chunk(
            &mut out,
            b"IDAT",
            &[
                0x78, 0x01, 0x01, 3, 0, 0xFC, 0xFF, 0, 0, 1, 0x00, 0x04, 0x00, 0x02,
            ],
        );
        chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn the_crc_is_png_s() {
        // The IEND chunk every PNG ends with.
        assert_eq!(crc32(&[b"IEND"]), 0xAE42_6082);
    }

    #[test]
    fn replace_palette_rewrites_only_plte_and_rejects_bad_inputs() {
        let original = tiny_indexed();
        let swapped = replace_palette(&original, &[[10, 20, 30], [40, 50, 60]]).unwrap();
        assert_eq!(swapped.len(), original.len());
        let plte = swapped.windows(4).position(|w| w == b"PLTE").unwrap();
        assert_eq!(&swapped[plte + 4..plte + 10], &[10, 20, 30, 40, 50, 60]);
        assert_eq!(
            &swapped[plte + 10..plte + 14],
            &crc32(&[b"PLTE", &[10, 20, 30, 40, 50, 60]]).to_be_bytes()
        );
        assert_eq!(&swapped[..plte + 4], &original[..plte + 4]);
        assert_eq!(&swapped[plte + 14..], &original[plte + 14..]);

        assert!(replace_palette(&original, &[[0, 0, 0]]).is_err());
        assert!(replace_palette(b"not a png", &[[0, 0, 0], [1, 1, 1]]).is_err());
        assert!(replace_palette(&original[..original.len() - 2], &[[0, 0, 0], [1, 1, 1]]).is_err());
        let mut rgb = original;
        rgb[25] = 2;
        assert!(replace_palette(&rgb, &[[0, 0, 0], [1, 1, 1]]).is_err());
    }

    #[test]
    fn index_png_rewrites_only_the_palette() {
        let original = tiny_indexed();
        let indexed = index_png(&original).unwrap();
        assert_eq!(indexed.len(), original.len());
        let plte = indexed.windows(4).position(|w| w == b"PLTE").unwrap();
        assert_eq!(&indexed[plte + 4..plte + 10], &[0, 0, 0, 1, 0, 0]);
        assert_eq!(
            &indexed[plte + 10..plte + 14],
            &crc32(&[b"PLTE", &[0, 0, 0, 1, 0, 0]]).to_be_bytes()
        );
        // Everything else is byte for byte the same.
        assert_eq!(&indexed[..plte + 4], &original[..plte + 4]);
        assert_eq!(&indexed[plte + 14..], &original[plte + 14..]);
    }

    #[test]
    fn index_png_refuses_what_it_cannot_index() {
        assert!(index_png(b"not a png").unwrap_err().contains("not a PNG"));
        let original = tiny_indexed();
        assert!(
            index_png(&original[..original.len() - 2])
                .unwrap_err()
                .contains("truncated")
        );
        let mut rgb = original.clone();
        rgb[8 + 8 + 9] = 2;
        assert!(index_png(&rgb).unwrap_err().contains("indexed"));
        assert!(is_baked_png(&rgb));
        assert!(!is_baked_png(&original));
        assert!(!is_baked_png(b"not a png"));
        let mut rgba = original;
        rgba[25] = 6;
        assert!(is_baked_png(&rgba));
    }

    #[test]
    fn index_png_refuses_a_palette_that_is_not_whole_entries() {
        // Empty, a partial entry, and 257 entries (past what an index byte holds).
        for plte in [&[][..], &[9, 9, 9, 200][..], &[0u8; 771][..]] {
            let err = index_png(&indexed_with_palette(plte)).unwrap_err();
            assert!(err.contains("PLTE"), "{} bytes: {err}", plte.len());
        }
        assert!(index_png(&indexed_with_palette(&[0u8; 768])).is_ok());
        // A declared length past the end of the data is truncation.
        let mut huge = tiny_indexed();
        let plte = huge.windows(4).position(|w| w == b"PLTE").unwrap();
        huge[plte - 4..plte].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(index_png(&huge).unwrap_err().contains("truncated"));
    }

    #[test]
    fn cram_rgb_reads_three_bits_a_component() {
        assert_eq!(cram_rgb(0x0000), [0, 0, 0]);
        assert_eq!(cram_rgb(0x0EEE), [238, 238, 238]);
        // Red 1, green 2, blue 3; the unread bits change nothing.
        assert_eq!(cram_rgb(0x0642), [32, 68, 98]);
        assert_eq!(cram_rgb(0xF643), [32, 68, 98]);
    }

    #[test]
    fn a_layout_maps_each_index_to_its_line() {
        let sprite = IndexLayout::Line(2);
        assert_eq!(sprite.slot(0), None, "index 0 is transparent");
        assert_eq!(sprite.slot(1), Some(33));
        assert_eq!(sprite.slot(15), Some(47));
        assert_eq!(sprite.slot(16), None);
        // Panel 0's layers: art tiles $8100 (line 0) and $A100 (line 1).
        let panel = IndexLayout::Panel {
            a: IndexLayout::art_tile_line(0x8100),
            b: IndexLayout::art_tile_line(0xA100),
        };
        assert_eq!(panel, IndexLayout::Panel { a: 0, b: 1 });
        assert_eq!(panel.slot(0), None);
        assert_eq!(panel.slot(1), Some(0), "A's colour 0");
        assert_eq!(panel.slot(16), Some(15));
        assert_eq!(panel.slot(17), Some(16), "B's colour 0");
        assert_eq!(panel.slot(32), Some(31));
        assert_eq!(panel.slot(33), None);
        // A plane: every slot is its own index, index 0 the backdrop.
        assert_eq!(IndexLayout::Plane.slot(0), Some(0));
        assert_eq!(IndexLayout::Plane.slot(17), Some(17));
        assert_eq!(IndexLayout::Plane.slot(63), Some(63));
        assert_eq!(IndexLayout::Plane.slot(64), None);
        // Bit 12 (vertical flip) is not a palette bit.
        assert_eq!(IndexLayout::art_tile_line(0x7000), 3);
        assert_eq!(IndexLayout::art_tile_line(0x1000), 0);
    }

    #[test]
    fn recolor_reads_each_index_through_its_slot() {
        let mut cram = [0u16; 64];
        cram[16 + 1] = 0x000E;
        cram[32 + 1] = 0x0E00;
        // Index 1 of a line-1 image is slot 17; of a line-2 image, slot 33.
        let line = |base: usize| move |index: u8| (index != 0).then_some(base + usize::from(index));
        assert_eq!(
            recolor(&[1, 0], &[255, 0], line(16), &cram),
            [238, 0, 0, 255, 0, 0, 0, 0]
        );
        assert_eq!(recolor(&[1], &[255], line(32), &cram), [0, 0, 238, 255]);
        // A transparent pixel stays so whatever its index.
        assert_eq!(recolor(&[1], &[0], line(16), &cram), [0, 0, 0, 0]);
        // A slot past the buffer draws nothing rather than a wrong colour.
        assert_eq!(recolor(&[1], &[255], line(64), &cram), [0, 0, 0, 0]);
    }
    fn vehicle_recolor_failures(line: u8) -> Vec<&'static str> {
        let mut before = [0x0222; 64];
        before[49] = 0x000E;
        let mut after = before;
        after[49] = 0x0E00;
        let indices = [1, 0, 2, 1];
        let alpha = [255, 255, 0, 255];
        let draw = |line, words: &[u16]| {
            recolor(&indices, &alpha, |i| IndexLayout::Line(line).slot(i), words)
        };
        let first = draw(line, &before);
        let changed = draw(line, &after);
        let mut failures = Vec::new();
        if first[..4] != [238, 0, 0, 255] || changed[..4] != [0, 0, 238, 255] {
            failures.push("vehicle pixels must read line 3");
        }
        if first[4..12] != [0; 8] || changed[4..12] != [0; 8] {
            failures.push("transparent pixels changed");
        }
        if draw(2, &before) != draw(2, &after) {
            failures.push("another line changed");
        }
        failures
    }

    #[test]
    fn vehicle_recolor_changes_only_its_line_and_keeps_transparency() {
        assert!(vehicle_recolor_failures(3).is_empty());
    }

    #[test]
    fn vehicle_recolor_check_rejects_a_wrong_line() {
        assert_eq!(
            vehicle_recolor_failures(2),
            ["vehicle pixels must read line 3"]
        );
    }
}

#[cfg(test)]
mod inverse_tests {
    #[test]
    fn every_cram_colour_round_trips_and_off_ramp_colours_are_refused() {
        for word in 0..=0xEEE {
            if word & !0xEEE == 0 {
                assert_eq!(super::cram_word(super::cram_rgb(word)), Some(word));
            }
        }
        assert_eq!(super::cram_word([1, 0, 0]), None);
    }
}
