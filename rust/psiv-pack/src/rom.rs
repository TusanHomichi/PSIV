//! The one ROM the pack is built from, and the check that refuses any other.
//!
//! The identity is the image's SHA-256 (retired `psiv_tools.core`,
//! `EXPECTED_SHA256`). The refusal's wording is the original builder's, so the
//! setup screen keeps the established refusal wording. CLI tests exercise
//! wrong and unreadable ROMs without changing the output.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use sha2::{Digest as _, Sha256};

use crate::PackError;
use crate::decode::Decodes;
use crate::maps::{ExtractedMaps, extract_maps};
use crate::png::hex;
use crate::sprites::objects::{FieldObjectRoutine, scan_field_objects};

/// Exact length of the unheadered US retail image in bytes.
pub const RETAIL_ROM_BYTES: u64 = 3_145_728;

/// SHA-256 of the US retail image (matching retired `psiv_tools.core`).
pub const EXPECTED_SHA256: &str =
    "511f35cc11f88316f8b8940e28ab298bd75a4da193672a80172884d6eb913b6a";

/// A pinned region of the US retail ROM: `(length, sha256)`.
/// Held by digest rather than raw bytes so source carries no cartridge content (#461).
pub type Pin = (usize, &'static str);

/// A byte or scalar value formatted as `0x` and two upper-case hex digits.
pub fn hex2(value: impl Into<u64>) -> String {
    format!("0x{:02X}", value.into())
}

/// A word value formatted as `0x` and four upper-case hex digits.
pub fn hex4(value: u16) -> String {
    format!("0x{value:04X}")
}

/// A ROM offset or address as the pack writes it: `0x` and six upper-case
/// hex digits.
pub fn hex6(value: usize) -> String {
    format!("0x{value:06X}")
}

/// `_safe`: a label as a file name, each character but letters, digits,
/// `-` and `_` made `_`.
pub fn safe_filename(label: &str) -> String {
    label
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// SHA-256 of `bytes`, as lowercase hex.
pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// `rom[at..at + len]`, if the ROM holds all of it.
fn region(rom: &[u8], at: usize, len: usize) -> Option<&[u8]> {
    rom.get(at..at.checked_add(len)?)
}

/// Whether `rom[at..at + len]` exists and matches `digest`.
pub fn matches_pin(rom: &[u8], at: usize, (len, digest): (usize, &str)) -> bool {
    region(rom, at, len).is_some_and(|bytes| sha256(bytes) == digest)
}

/// What `rom[at..at + len]` holds instead of its pin, for a refusal: its
/// SHA-256, never the bytes themselves (#461), or that the ROM ends first.
pub fn pin_mismatch(rom: &[u8], at: usize, len: usize) -> String {
    region(rom, at, len).map_or_else(
        || "the ROM ends first".to_owned(),
        |bytes| format!("sha256 {}", sha256(bytes)),
    )
}

/// Return `rom[at..at + len]` if it matches `digest`, otherwise refuse.
pub fn pinned<'a>(
    rom: &'a [u8],
    at: usize,
    (len, digest): (usize, &str),
    what: &str,
) -> Result<&'a [u8], PackError> {
    let bytes = region(rom, at, len).ok_or_else(|| {
        PackError(format!(
            "{what} at 0x{at:06X} (+{len}) runs past the end of the ROM"
        ))
    })?;
    if sha256(bytes) != digest {
        return Err(PackError(format!(
            "{what} at 0x{at:06X}: retail digest mismatch (got {})",
            pin_mismatch(rom, at, len)
        )));
    }
    Ok(bytes)
}

/// The verified ROM image, and what several sections read from it, worked
/// out once for the build by whichever section asks first.
pub struct Rom {
    bytes: Arc<[u8]>,
    sha256: String,
    decodes: OnceLock<Decodes<'static>>,
    maps: OnceLock<Result<ExtractedMaps, PackError>>,
    routines: OnceLock<Result<Vec<FieldObjectRoutine>, PackError>>,
    names: OnceLock<Result<serde_json::Value, PackError>>,
}

impl Rom {
    /// Read `path` and refuse anything but the US retail image.
    pub fn read(path: &Path) -> Result<Self, PackError> {
        let bytes = std::fs::read(path)
            .map_err(|e| PackError(format!("cannot read {}: {e}", path.display())))?;
        Self::verify(path, bytes)
    }

    /// Refuse `bytes`, read from `path`, unless they are the US retail image.
    pub fn verify(path: &Path, bytes: Vec<u8>) -> Result<Self, PackError> {
        let sha256 = sha256(&bytes);
        if sha256 != EXPECTED_SHA256 {
            return Err(PackError(wrong_rom(path, &sha256)));
        }
        Ok(Rom::new(bytes, sha256))
    }

    fn new(bytes: Vec<u8>, sha256: String) -> Self {
        Rom {
            bytes: bytes.into(),
            sha256,
            decodes: OnceLock::new(),
            maps: OnceLock::new(),
            routines: OnceLock::new(),
            names: OnceLock::new(),
        }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The image's SHA-256, lowercase hex, hashed once when it was read.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// The build's one decode table, so a stream several sections read is
    /// decoded once.
    pub fn decodes(&self) -> &Decodes<'_> {
        self.decodes
            .get_or_init(|| Decodes::shared(Arc::clone(&self.bytes)))
    }

    /// Every `FieldMapPtrs` record, walked once.
    pub fn maps(&self) -> Result<&ExtractedMaps, PackError> {
        self.maps
            .get_or_init(|| extract_maps(&self.bytes, self.decodes()))
            .as_ref()
            .map_err(Clone::clone)
    }

    /// The field object routines, scanned once.
    pub fn field_object_routines(&self) -> Result<&[FieldObjectRoutine], PackError> {
        self.routines
            .get_or_init(|| scan_field_objects(&self.bytes))
            .as_ref()
            .map(Vec::as_slice)
            .map_err(Clone::clone)
    }

    /// The cartridge's name tables (`extract_names`), read once.
    pub fn names(&self) -> Result<&serde_json::Value, PackError> {
        self.names
            .get_or_init(|| crate::text::extract_names(&self.bytes)?.to_value())
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Unchecked bytes, for tests of the machinery around the sections.
    #[cfg(test)]
    pub(crate) fn for_tests(bytes: Vec<u8>) -> Self {
        let sha = sha256(&bytes);
        Rom::new(bytes, sha)
    }

    /// Own handle to the same verified image with fresh lazy section caches.
    #[cfg(test)]
    pub(crate) fn fresh_decode_clone(&self) -> Self {
        Rom {
            bytes: Arc::clone(&self.bytes),
            sha256: self.sha256.clone(),
            decodes: OnceLock::new(),
            maps: OnceLock::new(),
            routines: OnceLock::new(),
            names: OnceLock::new(),
        }
    }
}

/// The refusal, worded as `psiv_tools.core.read_rom` words it. It names the
/// file, not its path, which would put the player's folders on the setup
/// screen and in every screenshot of it.
pub fn wrong_rom(path: &Path, sha: &str) -> String {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    format!(
        "{name} is not the US retail ROM PSIV builds from: its SHA-256 is {sha}, \
         expected {EXPECTED_SHA256}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_another_image_in_the_python_wording() {
        let error = Rom::verify(Path::new("other-image"), vec![0; 0x400])
            .err()
            .expect("zeros are not the retail ROM");
        let sha = sha256(&[0u8; 0x400]);
        assert_eq!(
            error.0,
            format!(
                "other-image is not the US retail ROM PSIV builds from: its SHA-256 is {sha}, \
                 expected {EXPECTED_SHA256}"
            )
        );
    }

    #[test]
    fn the_refusal_names_the_file_not_the_folders_it_is_in() {
        let path = Path::new("home")
            .join("player")
            .join("Downloads")
            .join("game.bin");
        let error = Rom::verify(&path, vec![0; 0x400])
            .err()
            .expect("zeros are refused");
        assert!(
            error.0.starts_with("game.bin is not the US retail ROM"),
            "{}",
            error.0
        );
        assert!(!error.0.contains("player"), "{}", error.0);
    }

    #[test]
    fn pinned_regions_accept_matching_digests_and_refuse_mutations_or_truncation() {
        let rom = [1u8, 2, 3, 4];
        let pin: Pin = (
            2,
            "a12871fee210fb8619291eaea194581cbd2531e4b23759d225f6806923f63222",
        );
        assert!(matches_pin(&rom, 0, pin));
        assert!(!matches_pin(&rom, 1, pin));
        assert!(!matches_pin(&rom, 3, pin));
        assert_eq!(pinned(&rom, 0, pin, "region").unwrap(), &[1, 2]);
        let err = pinned(&rom, 1, pin, "region").unwrap_err();
        // The refusal names what is there by digest, never by its bytes.
        assert_eq!(
            err.0,
            "region at 0x000001: retail digest mismatch (got sha256 \
             ee9040f65c341855e070ff438eb0ea9d5b831b2a2c270fb7ef592d750408e3b3)"
        );
        assert!(pinned(&rom, 3, pin, "region").is_err());
        assert!(pinned(&rom, usize::MAX, pin, "region").is_err());
        assert!(!matches_pin(&rom, usize::MAX, pin));
        assert_eq!(pin_mismatch(&rom, 3, 2), "the ROM ends first");
    }
}
