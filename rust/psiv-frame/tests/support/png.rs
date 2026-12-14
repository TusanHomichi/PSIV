//! Minimal PNG writer for tests using `flate2` for zlib and CRC-32.
//!
//! Deliberately skips header, palette, and `tRNS` validation so unit tests can
//! synthesize malformed inputs while integration tests share the same encoder
//! for RGBA and `tRNS`-keyed RGB fixtures.

use std::io::Write as _;

use flate2::{Compression, Crc, write::ZlibEncoder};

const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// Unvalidated PNG fields for valid or intentionally malformed test fixtures.
pub struct RawPng<'a> {
    pub width: u32,
    pub height: u32,
    pub depth: u8,
    pub colour: u8,
    pub plte: Option<&'a [u8]>,
    pub trns: Option<&'a [u8]>,
    pub pixels: &'a [u8],
}

impl RawPng<'_> {
    /// Encode into PNG bytes with filter-0 rows, stored zlib blocks, and valid CRCs.
    pub fn encode(&self) -> Vec<u8> {
        let channels = match self.colour {
            0 | 3 => 1usize,
            2 => 3,
            4 => 2,
            6 => 4,
            other => panic!("unsupported synthetic PNG colour type {other}"),
        };
        let bytes_per_sample = usize::from(self.depth).div_ceil(8);
        let stride = self.width as usize * channels * bytes_per_sample;
        let height = self.height as usize;
        assert_eq!(
            self.pixels.len(),
            stride * height,
            "pixel buffer length must match {}x{} ({stride} bytes/row)",
            self.width,
            self.height,
        );

        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::none());
        for row in 0..height {
            encoder.write_all(&[0]).expect("zlib filter byte");
            encoder
                .write_all(&self.pixels[row * stride..(row + 1) * stride])
                .expect("zlib row");
        }
        let idat = encoder.finish().expect("zlib stream finishes");

        let mut out = SIGNATURE.to_vec();
        let mut ihdr = [0u8; 13];
        ihdr[..4].copy_from_slice(&self.width.to_be_bytes());
        ihdr[4..8].copy_from_slice(&self.height.to_be_bytes());
        ihdr[8..].copy_from_slice(&[self.depth, self.colour, 0, 0, 0]);
        write_chunk(&mut out, b"IHDR", &ihdr);
        if let Some(plte) = self.plte {
            write_chunk(&mut out, b"PLTE", plte);
        }
        if let Some(trns) = self.trns {
            write_chunk(&mut out, b"tRNS", trns);
        }
        write_chunk(&mut out, b"IDAT", &idat);
        write_chunk(&mut out, b"IEND", b"");
        out
    }
}

fn write_chunk(out: &mut Vec<u8>, kind: &[u8; 4], payload: &[u8]) {
    let length = u32::try_from(payload.len()).expect("PNG chunk under 4 GiB");
    out.extend_from_slice(&length.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(payload);
    let mut crc = Crc::new();
    crc.update(kind);
    crc.update(payload);
    out.extend_from_slice(&crc.sum().to_be_bytes());
}
