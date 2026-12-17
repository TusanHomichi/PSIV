//! The pack's PNG files: encoder ported from retired `psiv_tools.png`, and its image digest.
//!
//! The same chunks as the Python encoder: IHDR (8-bit, no interlace), PLTE
//! and a tRNS cut after its last transparent entry for an indexed image, one
//! IDAT with filter type 0 on every row, IEND. The deflate stream is not the
//! same bytes (zlib, zlib-ng and miniz compress alike rows differently), so a
//! PNG matches the Python builder's by [`image_sha256`], taken over what the
//! file decodes to, never by the file's own SHA-256.

use std::io::{BufWriter, Write as _};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use sha2::{Digest as _, Sha256};

const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const COLOR_TYPE_RGB: u8 = 2;
const COLOR_TYPE_INDEXED: u8 = 3;
/// Adaptive PNG deflate compression: any level decodes to the exact same pixels
/// and [`image_sha256`]. Small buffers (< 8 KiB, e.g. battle sprite frames) use
/// fast level 1; larger buffers (e.g. map sheets) use level 3 so PNG size stays
/// compact while avoiding level 6's slow search chains.
const SMALL_BUFFER_BYTES: usize = 8 * 1024;
const SMALL_LEVEL: u32 = 1;
const LARGE_LEVEL: u32 = 3;
const IMAGE_DIGEST_DOMAIN: &[u8] = b"psiv-image-sha256-v1\0";
/// How much of the filtered rows reaches the deflater at once: one call per
/// row (and one per filter byte) costs more than compressing them.
const DEFLATE_BUFFER: usize = 64 * 1024;

fn compression_for(pixel_bytes: usize) -> Compression {
    if pixel_bytes < SMALL_BUFFER_BYTES {
        Compression::new(SMALL_LEVEL)
    } else {
        Compression::new(LARGE_LEVEL)
    }
}

/// A PNG the encoder refuses to write, or a file the digest cannot read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PngError(pub String);

impl std::fmt::Display for PngError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PngError {}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    let length = u32::try_from(payload.len()).expect("a PNG chunk under 4 GiB");
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    let mut crc = flate2::Crc::new();
    crc.update(kind);
    crc.update(payload);
    out.extend_from_slice(&crc.sum().to_be_bytes());
}

/// The IHDR payload: 8-bit, deflate, adaptive filtering, no interlace.
fn ihdr(width: u32, height: u32, color_type: u8) -> Result<[u8; 13], PngError> {
    if width == 0 || height == 0 {
        return Err(PngError(format!(
            "Image dimensions must be positive, got {width}x{height}"
        )));
    }
    let mut payload = [0u8; 13];
    payload[..4].copy_from_slice(&width.to_be_bytes());
    payload[4..8].copy_from_slice(&height.to_be_bytes());
    payload[8..].copy_from_slice(&[8, color_type, 0, 0, 0]);
    Ok(payload)
}

/// Refuse a pixel buffer that is not `height` rows of `stride` bytes.
fn check_rows(pixels: &[u8], stride: usize, height: usize) -> Result<(), PngError> {
    let expected = stride.checked_mul(height);
    if expected != Some(pixels.len()) {
        return Err(PngError(format!(
            "Pixel buffer is {} bytes, expected {} ({height} rows of {stride})",
            pixels.len(),
            expected.map_or_else(|| "more than memory holds".to_owned(), |n| n.to_string())
        )));
    }
    Ok(())
}

/// One IDAT: every row behind filter type 0, deflated once.
fn idat(out: &mut Vec<u8>, pixels: &[u8], stride: usize) {
    let encoder = ZlibEncoder::new(
        Vec::with_capacity(pixels.len() / 2 + 64),
        compression_for(pixels.len()),
    );
    // Never flushed: a flush would end a deflate block early. `into_inner`
    // only writes what is buffered. Cap capacity to the filtered payload so
    // small sprite frames do not allocate 64 KiB each.
    let filtered_len = pixels.len() + pixels.len() / stride;
    let mut rows = BufWriter::with_capacity(filtered_len.min(DEFLATE_BUFFER), encoder);
    for row in pixels.chunks_exact(stride) {
        rows.write_all(&[0]).expect("writing to a Vec");
        rows.write_all(row).expect("writing to a Vec");
    }
    let compressed = rows
        .into_inner()
        .map_err(|e| e.into_error())
        .and_then(ZlibEncoder::finish)
        .expect("writing to a Vec");
    chunk(out, b"IDAT", &compressed);
}

/// What an indexed image's PNG says besides its rows: IHDR, PLTE and the
/// tRNS cut after its last transparent entry (empty when every entry is
/// opaque). Refused exactly as [`encode_indexed`] refuses.
struct Indexed {
    ihdr: [u8; 13],
    plte: Vec<u8>,
    trns: Vec<u8>,
}

impl Indexed {
    fn new(
        width: u32,
        height: u32,
        pixels: &[u8],
        palette: &[[u8; 3]],
        transparent: &[u8],
    ) -> Result<Self, PngError> {
        if !(1..=256).contains(&palette.len()) {
            return Err(PngError(format!(
                "Palette must hold 1..256 colours, got {}",
                palette.len()
            )));
        }
        // The largest index is the one an out-of-range image is refused by.
        // A fold, unlike `max`, need not find which pixel holds it, so it
        // runs vectorised.
        let index = pixels.iter().fold(0, |largest, &pixel| largest.max(pixel));
        if usize::from(index) >= palette.len() {
            return Err(PngError(format!(
                "Pixel index {index} has no palette entry ({} colours)",
                palette.len()
            )));
        }
        let ihdr = ihdr(width, height, COLOR_TYPE_INDEXED)?;
        let mut alpha = vec![255u8; palette.len()];
        for &index in transparent {
            if usize::from(index) >= palette.len() {
                return Err(PngError(format!(
                    "Transparent index {index} is outside the palette"
                )));
            }
            alpha[usize::from(index)] = 0;
        }
        // tRNS may be truncated after the last non-opaque entry.
        alpha.truncate(
            alpha
                .iter()
                .rposition(|&a| a != 255)
                .map_or(0, |last| last + 1),
        );
        check_rows(pixels, width as usize, height as usize)?;
        Ok(Indexed {
            ihdr,
            plte: palette.as_flattened().to_vec(),
            trns: alpha,
        })
    }

    fn encode(&self, pixels: &[u8], width: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(pixels.len() / 2 + self.plte.len() + 128);
        out.extend_from_slice(SIGNATURE);
        chunk(&mut out, b"IHDR", &self.ihdr);
        chunk(&mut out, b"PLTE", &self.plte);
        if !self.trns.is_empty() {
            chunk(&mut out, b"tRNS", &self.trns);
        }
        idat(&mut out, pixels, width as usize);
        chunk(&mut out, b"IEND", b"");
        out
    }

    fn sha256(&self, pixels: &[u8]) -> String {
        digest(&self.ihdr, &self.plte, &self.trns, pixels)
    }
}

/// An 8-bit indexed image: `pixels` row-major, one palette index each;
/// `transparent` lists the indices that become fully transparent.
pub fn encode_indexed(
    width: u32,
    height: u32,
    pixels: &[u8],
    palette: &[[u8; 3]],
    transparent: &[u8],
) -> Result<Vec<u8>, PngError> {
    Ok(Indexed::new(width, height, pixels, palette, transparent)?.encode(pixels, width))
}

/// [`encode_indexed`] and the file's [`image_sha256`], the digest taken from
/// what the file is made of rather than by decoding it again.
pub fn encode_indexed_with_sha256(
    width: u32,
    height: u32,
    pixels: &[u8],
    palette: &[[u8; 3]],
    transparent: &[u8],
) -> Result<(Vec<u8>, String), PngError> {
    let image = Indexed::new(width, height, pixels, palette, transparent)?;
    Ok((image.encode(pixels, width), image.sha256(pixels)))
}

/// The [`image_sha256`] of the file [`encode_indexed`] would write, without
/// writing it.
pub fn indexed_sha256(
    width: u32,
    height: u32,
    pixels: &[u8],
    palette: &[[u8; 3]],
    transparent: &[u8],
) -> Result<String, PngError> {
    Ok(Indexed::new(width, height, pixels, palette, transparent)?.sha256(pixels))
}

/// An indexed PNG this encoder wrote, under another palette of the same
/// length: the file [`encode_indexed`] writes for the same pixels and
/// transparency under `palette`, byte for byte, without deflating the rows
/// again. Only PLTE and its CRC change. One owner:
/// [`psiv_data::color::replace_palette`].
pub fn recolor_indexed(png: &[u8], palette: &[[u8; 3]]) -> Result<Vec<u8>, PngError> {
    psiv_data::color::replace_palette(png, palette).map_err(PngError)
}

/// `index_png`: an indexed PNG with its palette replaced by `(index, 0, 0)`,
/// IDAT, dimensions and transparency preserved. The renderer samples the CRAM
/// index from red, never guessing a slot from an RGB value. One owner,
/// [`psiv_data::color::index_png`], which the shell also uses.
pub fn index_png(data: &[u8]) -> Result<Vec<u8>, PngError> {
    psiv_data::color::index_png(data).map_err(PngError)
}

/// An 8-bit-per-channel truecolour image; `pixels` is RGB triples.
pub fn encode_rgb(width: u32, height: u32, pixels: &[u8]) -> Result<Vec<u8>, PngError> {
    let header = ihdr(width, height, COLOR_TYPE_RGB)?;
    let stride = width as usize * 3;
    check_rows(pixels, stride, height as usize)?;
    let mut out = Vec::with_capacity(pixels.len() / 2 + 128);
    out.extend_from_slice(SIGNATURE);
    chunk(&mut out, b"IHDR", &header);
    idat(&mut out, pixels, stride);
    chunk(&mut out, b"IEND", b"");
    Ok(out)
}

fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let estimate = i16::from(left) + i16::from(up) - i16::from(corner);
    let to_left = (estimate - i16::from(left)).abs();
    let to_up = (estimate - i16::from(up)).abs();
    let to_corner = (estimate - i16::from(corner)).abs();
    if to_left <= to_up && to_left <= to_corner {
        left
    } else if to_up <= to_corner {
        up
    } else {
        corner
    }
}

/// The bytes `height` filtered rows of `stride` take, or an error when they
/// cannot be counted.
fn filtered_size(stride: usize, height: usize) -> Result<usize, PngError> {
    stride
        .checked_add(1)
        .and_then(|row| row.checked_mul(height))
        .ok_or_else(|| PngError(format!("{height} rows of {stride} bytes are too many")))
}

fn unfilter_row(
    filter: u8,
    row: &mut [u8],
    previous: &[u8],
    bpp: usize,
    y: usize,
) -> Result<(), PngError> {
    let stride = row.len();
    match filter {
        0 => {}
        1 => {
            for x in bpp..stride {
                row[x] = row[x].wrapping_add(row[x - bpp]);
            }
        }
        2 => {
            for x in 0..stride {
                row[x] = row[x].wrapping_add(previous[x]);
            }
        }
        3 => {
            for x in 0..stride {
                let left = if x >= bpp { row[x - bpp] } else { 0 };
                let mean = ((u16::from(left) + u16::from(previous[x])) >> 1) as u8;
                row[x] = row[x].wrapping_add(mean);
            }
        }
        4 => {
            for x in 0..stride {
                let left = if x >= bpp { row[x - bpp] } else { 0 };
                let corner = if x >= bpp { previous[x - bpp] } else { 0 };
                row[x] = row[x].wrapping_add(paeth(left, previous[x], corner));
            }
        }
        kind => {
            return Err(PngError(format!(
                "Scanline {y} has filter type {kind}, not 0-4"
            )));
        }
    }
    Ok(())
}

fn bpp_for_colour(colour: u8) -> usize {
    match colour {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => 0,
    }
}

struct IdatReader<'a> {
    data: &'a [u8],
    slices: &'a [(usize, usize)],
    index: usize,
    offset: usize,
}

impl<'a> IdatReader<'a> {
    fn new(data: &'a [u8], slices: &'a [(usize, usize)]) -> Self {
        Self {
            data,
            slices,
            index: 0,
            offset: 0,
        }
    }
}

impl std::io::Read for IdatReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while let Some(&(start, end)) = self.slices.get(self.index) {
            let chunk = &self.data[start + self.offset..end];
            if chunk.is_empty() {
                self.index += 1;
                self.offset = 0;
                continue;
            }
            let n = chunk.len().min(buf.len());
            buf[..n].copy_from_slice(&chunk[..n]);
            self.offset += n;
            return Ok(n);
        }
        Ok(0)
    }
}

fn read_fill(reader: &mut impl std::io::Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

/// Parsed PNG header and palette/transparency chunks before streaming rows.
/// 8-bit, non-interlaced images only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header<'a> {
    /// The IHDR payload, 13 bytes.
    pub header: &'a [u8],
    pub width: usize,
    pub height: usize,
    /// The colour type: 0 grey, 2 RGB, 3 indexed, 4 grey and alpha, 6 RGBA.
    pub colour: u8,
    pub plte: &'a [u8],
    pub trns: &'a [u8],
}

/// A PNG file's image: its IHDR, its PLTE and tRNS payloads (empty when
/// absent) and the unfiltered rows. 8-bit, non-interlaced images only.
pub struct Image<'a> {
    /// The IHDR payload, 13 bytes.
    pub header: &'a [u8],
    pub width: usize,
    pub height: usize,
    /// The colour type: 0 grey, 2 RGB, 3 indexed, 4 grey and alpha, 6 RGBA.
    pub colour: u8,
    pub plte: &'a [u8],
    pub trns: &'a [u8],
    /// `height` rows of `width` pixels, each of the colour type's channels.
    pub pixels: Vec<u8>,
}

struct ParsedChunks<'a> {
    header: Header<'a>,
    bpp: usize,
    stride: usize,
    expected: usize,
    idat_slices: Vec<(usize, usize)>,
}

fn parse_chunks(data: &[u8]) -> Result<ParsedChunks<'_>, PngError> {
    if data.len() < 8 || &data[..8] != SIGNATURE {
        return Err(PngError("missing PNG signature".into()));
    }
    let mut pos = 8;
    let mut header: Option<&[u8]> = None;
    let mut plte: Option<&[u8]> = None;
    let mut trns: Option<&[u8]> = None;
    let mut idat_slices = Vec::new();
    loop {
        if pos + 12 > data.len() {
            return Err(PngError(format!("truncated chunk at byte {pos}")));
        }
        let length = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        let kind = &data[pos + 4..pos + 8];
        let end = pos + 12 + length;
        if end > data.len() {
            return Err(PngError(format!("truncated chunk at byte {pos}")));
        }
        let payload_start = pos + 8;
        let payload_end = payload_start + length;
        let payload = &data[payload_start..payload_end];
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(payload);
        if crc.sum().to_be_bytes() != data[payload_end..end] {
            return Err(PngError(format!("chunk at byte {pos} fails its CRC")));
        }
        pos = end;
        match kind {
            b"IHDR" if header.is_some() => return Err(PngError("duplicate IHDR".into())),
            b"IHDR" => header = Some(payload),
            _ if header.is_none() => return Err(PngError("IHDR must be the first chunk".into())),
            b"IDAT" => idat_slices.push((payload_start, payload_end)),
            b"PLTE" if plte.is_some() => return Err(PngError("duplicate PLTE".into())),
            b"PLTE" => plte = Some(payload),
            b"tRNS" if trns.is_some() => return Err(PngError("duplicate tRNS".into())),
            b"tRNS" => trns = Some(payload),
            b"IEND" if payload.is_empty() && pos == data.len() => break,
            b"IEND" => return Err(PngError("malformed or non-final IEND".into())),
            _ => {}
        }
    }
    let header = header
        .filter(|h| h.len() == 13)
        .ok_or_else(|| PngError("missing or malformed IHDR".into()))?;
    let width = u32::from_be_bytes(header[0..4].try_into().unwrap()) as usize;
    let height = u32::from_be_bytes(header[4..8].try_into().unwrap()) as usize;
    let (depth, colour, interlace) = (header[8], header[9], header[12]);
    let bpp = bpp_for_colour(colour);
    if depth != 8 || bpp == 0 || interlace != 0 {
        return Err(PngError(format!(
            "only 8-bit non-interlaced images decode, not depth {depth} \
             colour type {colour} interlace {interlace}"
        )));
    }
    let stride = width
        .checked_mul(bpp)
        .ok_or_else(|| PngError(format!("a row of {width} pixels is too wide")))?;
    let expected = filtered_size(stride, height)?;
    Ok(ParsedChunks {
        header: Header {
            header,
            width,
            height,
            colour,
            plte: plte.unwrap_or(&[]),
            trns: trns.unwrap_or(&[]),
        },
        bpp,
        stride,
        expected,
        idat_slices,
    })
}

/// Validates every PNG chunk CRC and `IHDR`, returning the parsed [`Header`]
/// without inflating `IDAT`.
pub fn parse_header(data: &[u8]) -> Result<Header<'_>, PngError> {
    parse_chunks(data).map(|parsed| parsed.header)
}

/// Stream-decode an 8-bit non-interlaced PNG one unfiltered row at a time,
/// checking every chunk's CRC and validating the exact inflated byte count.
///
/// Only two scanlines (`2 * width * bpp` bytes) are held during decoding.
/// `on_header` runs after chunk CRCs and `IHDR` validation, before inflating
/// `IDAT`, returning caller state `S`; `on_row` receives `(&mut state, y, row)`
/// for `y in 0..height`, and the final state `S` is returned on success.
pub fn decode_rows<'a, S, E>(
    data: &'a [u8],
    map_png_err: impl Fn(PngError) -> E,
    on_header: impl FnOnce(Header<'a>) -> Result<S, E>,
    mut on_row: impl FnMut(&mut S, usize, &[u8]) -> Result<(), E>,
) -> Result<S, E> {
    let parsed = parse_chunks(data).map_err(&map_png_err)?;
    let (height, bpp, stride, expected) = (
        parsed.header.height,
        parsed.bpp,
        parsed.stride,
        parsed.expected,
    );
    let mut state = on_header(parsed.header)?;
    let mut decoder = ZlibDecoder::new(IdatReader::new(data, &parsed.idat_slices));
    let mut prev = vec![0u8; stride];
    let mut curr = vec![0u8; stride];
    let mut filter = [0u8; 1];
    let mut inflated = 0usize;
    for y in 0..height {
        let got_filter = read_fill(&mut decoder, &mut filter)
            .map_err(|e| map_png_err(PngError(format!("IDAT does not inflate: {e}"))))?;
        if got_filter == 0 {
            return Err(map_png_err(PngError(format!(
                "IDAT inflates to {inflated} bytes, expected {expected} ({height} rows of 1 + {stride})"
            ))));
        }
        inflated += 1;
        let got_row = read_fill(&mut decoder, &mut curr)
            .map_err(|e| map_png_err(PngError(format!("IDAT does not inflate: {e}"))))?;
        inflated += got_row;
        if got_row != stride {
            return Err(map_png_err(PngError(format!(
                "IDAT inflates to {inflated} bytes, expected {expected} ({height} rows of 1 + {stride})"
            ))));
        }
        unfilter_row(filter[0], &mut curr, &prev, bpp, y).map_err(&map_png_err)?;
        on_row(&mut state, y, &curr)?;
        std::mem::swap(&mut prev, &mut curr);
    }
    let mut extra = [0u8; 1];
    let got_extra = read_fill(&mut decoder, &mut extra)
        .map_err(|e| map_png_err(PngError(format!("IDAT does not inflate: {e}"))))?;
    if got_extra != 0 {
        return Err(map_png_err(PngError(format!(
            "IDAT inflates to {} bytes, expected {expected} ({height} rows of 1 + {stride})",
            inflated + got_extra
        ))));
    }
    Ok(state)
}

/// Decode a PNG file, checking every chunk's CRC.
pub fn decode(data: &[u8]) -> Result<Image<'_>, PngError> {
    let (header, pixels) = decode_rows(
        data,
        |error| error,
        |header| {
            let bpp = bpp_for_colour(header.colour);
            Ok((
                header,
                Vec::with_capacity(header.width * header.height * bpp),
            ))
        },
        |(_, pixels), _y, row| {
            pixels.extend_from_slice(row);
            Ok(())
        },
    )?;
    Ok(Image {
        header: header.header,
        width: header.width,
        height: header.height,
        colour: header.colour,
        plte: header.plte,
        trns: header.trns,
        pixels,
    })
}

/// `psiv_tools.png.image_sha256`: the SHA-256 of the IHDR fields, the PLTE
/// and tRNS payloads and the unfiltered rows, so the same image gives the
/// same digest whichever deflate wrote it. 8-bit, non-interlaced images only.
pub fn image_sha256(data: &[u8]) -> Result<String, PngError> {
    let image = decode(data)?;
    Ok(digest(image.header, image.plte, image.trns, &image.pixels))
}

/// The image digest of its parts: what [`image_sha256`] reads out of a file
/// and [`encode_indexed_with_sha256`] already holds.
fn digest(header: &[u8], plte: &[u8], trns: &[u8], pixels: &[u8]) -> String {
    let mut digest = Sha256::new();
    digest.update(IMAGE_DIGEST_DOMAIN);
    digest.update(header);
    for (kind, payload) in [(b"PLTE", plte), (b"tRNS", trns)] {
        digest.update(kind);
        digest.update((payload.len() as u32).to_be_bytes());
        digest.update(payload);
    }
    digest.update(pixels);
    hex(&digest.finalize())
}

/// Lowercase hex, as Python's `hexdigest()`.
pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_index_image_changes_only_the_palette() {
        let image = encode_indexed(2, 1, &[0, 1], &[[9, 9, 9], [8, 8, 8]], &[0]).unwrap();
        let indexed = index_png(&image).unwrap();
        assert_eq!(indexed.len(), image.len());
        let palette = indexed
            .windows(4)
            .position(|window| window == b"PLTE")
            .unwrap();
        assert_eq!(indexed[palette + 4..palette + 10], [0, 0, 0, 1, 0, 0]);
        // Every other byte but the PLTE CRC is the original's.
        let skip = palette + 4..palette + 14;
        for (at, (a, b)) in image.iter().zip(&indexed).enumerate() {
            assert!(skip.contains(&at) || a == b, "byte {at}");
        }
        assert!(index_png(b"not a png").unwrap_err().0.contains("not a PNG"));
        assert!(
            index_png(&image[..image.len() - 2])
                .unwrap_err()
                .0
                .contains("truncated")
        );
        let rgb = encode_rgb(1, 1, &[1, 2, 3]).unwrap();
        assert!(
            index_png(&rgb)
                .unwrap_err()
                .0
                .contains("must be an indexed PNG")
        );
    }

    #[test]
    fn equal_rgb_slots_keep_distinct_indices_and_alpha() {
        let image = encode_indexed(3, 1, &[0, 1, 2], &[[0, 0, 0]; 3], &[0]).unwrap();
        let bytes = index_png(&image).unwrap();
        let indexed = decode(&bytes).unwrap();
        assert_eq!(indexed.pixels, [0, 1, 2]);
        assert_eq!(indexed.plte, [0, 0, 0, 1, 0, 0, 2, 0, 0]);
        assert_eq!(indexed.trns, [0]);
    }

    use super::*;

    #[test]
    fn indexed_round_trips_through_the_digest() {
        let palette = [[0, 0, 0], [255, 0, 0], [0, 255, 0]];
        let pixels = [0, 1, 2, 1, 0, 2];
        let png = encode_indexed(3, 2, &pixels, &palette, &[0]).unwrap();
        let changed = encode_indexed(3, 2, &[0, 1, 2, 1, 0, 1], &palette, &[0]).unwrap();
        let opaque = encode_indexed(3, 2, &pixels, &palette, &[]).unwrap();
        let a = image_sha256(&png).unwrap();
        assert_ne!(
            a,
            image_sha256(&changed).unwrap(),
            "a pixel is part of the image"
        );
        assert_ne!(
            a,
            image_sha256(&opaque).unwrap(),
            "tRNS is part of the image"
        );
    }

    #[test]
    fn encoder_refuses_what_python_refuses() {
        let palette = [[0, 0, 0]];
        assert!(encode_indexed(1, 1, &[1], &palette, &[]).is_err());
        assert!(encode_indexed(1, 1, &[0], &palette, &[1]).is_err());
        assert!(encode_indexed(0, 1, &[], &palette, &[]).is_err());
        assert!(encode_indexed(2, 1, &[0], &palette, &[]).is_err());
        assert!(encode_rgb(1, 1, &[0, 0]).is_err());
    }

    /// The rows deflated one `write_all` at a time, as the encoder did
    /// before it buffered them.
    fn unbuffered_idat(pixels: &[u8], stride: usize) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), compression_for(pixels.len()));
        for row in pixels.chunks_exact(stride) {
            encoder.write_all(&[0]).unwrap();
            encoder.write_all(row).unwrap();
        }
        encoder.finish().unwrap()
    }

    /// A deterministic image with long runs and noise, `width` x `height`.
    fn sample(width: usize, height: usize, colours: usize) -> Vec<u8> {
        let mut state = 0x2545_F491_u32;
        (0..width * height)
            .map(|i| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                if (i / 97) % 3 == 0 {
                    (state as usize % colours) as u8
                } else {
                    ((i / 211) % colours) as u8
                }
            })
            .collect()
    }

    #[test]
    fn buffered_rows_deflate_to_the_same_bytes() {
        // Rows far smaller and far larger than the buffer, and a total that
        // spans several buffers.
        for (width, height) in [(1, 1), (7, 3), (320, 224), (4096, 40), (70_000, 3)] {
            let pixels = sample(width, height, 64);
            let palette = [[1, 2, 3]; 64];
            let png = encode_indexed(width as u32, height as u32, &pixels, &palette, &[0]).unwrap();
            let mut expected = Vec::new();
            chunk(&mut expected, b"IDAT", &unbuffered_idat(&pixels, width));
            let tail = expected.len() + 12;
            assert_eq!(
                &png[png.len() - tail..png.len() - 12],
                expected,
                "{width}x{height}"
            );
            assert_eq!(decode(&png).unwrap().pixels, pixels);
            let rgb: Vec<u8> = pixels.iter().flat_map(|&p| [p, p ^ 1, 3]).collect();
            let png = encode_rgb(width as u32, height as u32, &rgb).unwrap();
            let mut expected = Vec::new();
            chunk(&mut expected, b"IDAT", &unbuffered_idat(&rgb, width * 3));
            let tail = expected.len() + 12;
            assert_eq!(
                &png[png.len() - tail..png.len() - 12],
                expected,
                "{width}x{height} rgb"
            );
        }
    }

    #[test]
    fn a_header_too_large_to_count_is_refused_before_inflating() {
        let mut header = Vec::new();
        header.extend_from_slice(&u32::MAX.to_be_bytes());
        header.extend_from_slice(&u32::MAX.to_be_bytes());
        header.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut png = SIGNATURE.to_vec();
        chunk(&mut png, b"IHDR", &header);
        chunk(&mut png, b"IDAT", &unbuffered_idat(&[0, 0, 0, 0], 4));
        chunk(&mut png, b"IEND", b"");
        let error = decode(&png).err().unwrap();
        assert!(error.0.contains("too many"), "{}", error.0);
    }

    #[test]
    fn the_digest_of_the_parts_is_the_digest_of_the_file() {
        let cases: [(u32, u32, usize, &[u8]); 6] = [
            (1, 1, 1, &[]),
            (3, 2, 3, &[0]),
            (16, 16, 16, &[0, 5]),
            (8, 4, 256, &[255]),
            (33, 7, 17, &[3, 16, 1]),
            (320, 224, 64, &[]),
        ];
        for (width, height, colours, transparent) in cases {
            let pixels = sample(width as usize, height as usize, colours);
            let palette: Vec<[u8; 3]> = (0..colours)
                .map(|i| [i as u8, (i * 7) as u8, (i * 13) as u8])
                .collect();
            let png = encode_indexed(width, height, &pixels, &palette, transparent).unwrap();
            let (fused, sha) =
                encode_indexed_with_sha256(width, height, &pixels, &palette, transparent).unwrap();
            assert_eq!(fused, png, "{width}x{height}");
            assert_eq!(sha, image_sha256(&png).unwrap(), "{width}x{height}");
            assert_eq!(
                indexed_sha256(width, height, &pixels, &palette, transparent).unwrap(),
                sha
            );
        }
        // Refused as the encoder refuses.
        let palette = [[0, 0, 0]];
        for (w, h, pixels, alpha) in [
            (1, 1, &[1u8][..], &[][..]),
            (1, 1, &[0], &[1]),
            (0, 1, &[], &[]),
            (2, 1, &[0], &[]),
        ] {
            let refused = encode_indexed(w, h, pixels, &palette, alpha).unwrap_err();
            assert_eq!(
                encode_indexed_with_sha256(w, h, pixels, &palette, alpha).unwrap_err(),
                refused
            );
            assert_eq!(
                indexed_sha256(w, h, pixels, &palette, alpha).unwrap_err(),
                refused
            );
        }
    }

    #[test]
    fn a_recoloured_file_is_the_file_encoded_under_the_new_palette() {
        let pixels = sample(40, 9, 16);
        let first: Vec<[u8; 3]> = (0..16).map(|i| [i, 0, 255 - i]).collect();
        let second: Vec<[u8; 3]> = (0..16).map(|i| [0, i * 3, i]).collect();
        for transparent in [&[][..], &[0][..], &[2, 15][..]] {
            let png = encode_indexed(40, 9, &pixels, &first, transparent).unwrap();
            let expected = encode_indexed(40, 9, &pixels, &second, transparent).unwrap();
            let recoloured = recolor_indexed(&png, &second).unwrap();
            assert_eq!(recoloured, expected);
            assert_eq!(
                image_sha256(&recoloured).unwrap(),
                indexed_sha256(40, 9, &pixels, &second, transparent).unwrap()
            );
        }
        let png = encode_indexed(40, 9, &pixels, &first, &[0]).unwrap();
        assert!(
            recolor_indexed(&png, &second[..15]).is_err(),
            "a shorter palette"
        );
        assert!(recolor_indexed(&encode_rgb(1, 1, &[1, 2, 3]).unwrap(), &second).is_err());
        assert!(recolor_indexed(b"not a png", &second).is_err());
    }

    #[test]
    fn png_requires_one_header_before_every_other_chunk() {
        let png = encode_rgb(1, 1, &[1, 2, 3]).unwrap();
        let twice = [&png[..33], &png[8..]].concat();
        let mut late = png[..8].to_vec();
        chunk(&mut late, b"tEXt", b"key\0value");
        late.extend_from_slice(&png[8..]);
        for bad in [twice, late] {
            assert!(parse_header(&bad).is_err());
            assert!(decode(&bad).is_err());
        }
    }

    #[test]
    fn png_requires_unique_palette_and_transparency_chunks() {
        let header = ihdr(1, 1, COLOR_TYPE_RGB).unwrap();
        let mut duplicate_plte = SIGNATURE.to_vec();
        chunk(&mut duplicate_plte, b"IHDR", &header);
        chunk(&mut duplicate_plte, b"PLTE", &[1, 2, 3]);
        chunk(&mut duplicate_plte, b"PLTE", &[1, 2, 3]);
        idat(&mut duplicate_plte, &[1, 2, 3], 3);
        chunk(&mut duplicate_plte, b"IEND", b"");
        assert_eq!(
            parse_header(&duplicate_plte).unwrap_err().0,
            "duplicate PLTE"
        );
        assert_eq!(
            decode(&duplicate_plte).err().expect("duplicate PLTE").0,
            "duplicate PLTE"
        );

        let mut single_trns = SIGNATURE.to_vec();
        chunk(&mut single_trns, b"IHDR", &header);
        chunk(&mut single_trns, b"tRNS", &[0, 0, 0, 0, 0, 0]);
        idat(&mut single_trns, &[1, 2, 3], 3);
        chunk(&mut single_trns, b"IEND", b"");
        assert!(decode(&single_trns).is_ok());

        let mut duplicate_trns = SIGNATURE.to_vec();
        chunk(&mut duplicate_trns, b"IHDR", &header);
        chunk(&mut duplicate_trns, b"tRNS", &[0, 0, 0, 0, 0, 0]);
        chunk(&mut duplicate_trns, b"tRNS", b"");
        idat(&mut duplicate_trns, &[1, 2, 3], 3);
        chunk(&mut duplicate_trns, b"IEND", b"");
        assert_eq!(
            parse_header(&duplicate_trns).unwrap_err().0,
            "duplicate tRNS"
        );
        assert_eq!(
            decode(&duplicate_trns).err().expect("duplicate tRNS").0,
            "duplicate tRNS"
        );
    }

    #[test]
    fn png_requires_the_empty_end_chunk_after_the_pixels() {
        let mut png = encode_rgb(1, 1, &[1, 2, 3]).unwrap();
        assert!(decode(&png).is_ok());
        png.truncate(png.len() - 12);
        assert!(decode(&png).is_err());
        chunk(&mut png, b"IEND", &[0]);
        assert!(decode(&png).is_err());
    }

    #[test]
    fn digest_refuses_a_damaged_file() {
        let mut png = encode_rgb(1, 1, &[1, 2, 3]).unwrap();
        let last = png.len() - 1;
        png[last] ^= 1;
        assert!(image_sha256(&png).is_err());
        assert!(image_sha256(b"not a png").is_err());
    }
}
