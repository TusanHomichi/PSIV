//! Size-bounded, symlink-confined [`kit_pack::PackSource`] backed by single-FD
//! `kit_io::open_regular_under_root` opens.
//!
//! Enforces explicit per-kind byte caps on every pack read (manifests, WASM
//! modules, WGSL shaders, and general assets) using `metadata().len()` plus
//! `Read::take(cap + 1)` on the same opened file descriptor — zero TOCTOU
//! reopens and strict regular-file confinement across mount, `AssetConflict`,
//! WASM/shader reads, and `stack_fingerprint()`.

use kit_pack::source::{DirectorySource, PackSource, RelPath, SourceError, SourceErrorKind};
use std::fmt;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Maximum raw byte size of `mod.json` (1 MiB, BOM-intact).
pub const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
/// Maximum raw byte size of a `.wasm` provider module (2 MiB).
pub const MAX_WASM_BYTES: usize = 2 * 1024 * 1024;
/// Maximum raw byte size of a `.wgsl` shader override (64 KiB).
pub const MAX_WGSL_BYTES: usize = 64 * 1024;
/// Maximum raw byte size of any other pack document or asset (16 MiB).
pub const MAX_GENERAL_ASSET_BYTES: usize = 16 * 1024 * 1024;

/// Typed error attached to [`SourceErrorKind::Container`] when a pack file
/// exceeds its configured byte cap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedReadError {
    /// Pack-relative path that exceeded its cap.
    pub path: String,
    /// Observed size (lower bound when truncated at `limit + 1`).
    pub observed_bytes: u64,
    /// Maximum permitted bytes for this file kind.
    pub limit_bytes: usize,
}

impl fmt::Display for BoundedReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "pack file `{}` ({} bytes) exceeds maximum allowed size of {} bytes",
            self.path, self.observed_bytes, self.limit_bytes
        )
    }
}

impl std::error::Error for BoundedReadError {}

/// Returns the strict byte cap for pack-relative `path`.
#[must_use]
pub fn byte_limit_for_path(path: &RelPath) -> usize {
    if path.as_str() == super::MOD_MANIFEST_FILE {
        return MAX_MANIFEST_BYTES;
    }
    match path.extension() {
        Some(ext) if ext.eq_ignore_ascii_case("wasm") => MAX_WASM_BYTES,
        Some(ext) if ext.eq_ignore_ascii_case("wgsl") => MAX_WGSL_BYTES,
        _ => MAX_GENERAL_ASSET_BYTES,
    }
}

/// Directory-backed [`PackSource`] enforcing regular-file symlink confinement
/// and per-kind byte caps on a single opened file descriptor per read.
#[derive(Debug, Clone)]
pub struct BoundedPackSource {
    root: PathBuf,
    label: String,
}

impl BoundedPackSource {
    /// Creates a bounded source rooted at directory `root`.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let label = root.display().to_string();
        Self { root, label }
    }

    fn error(&self, path: Option<String>, kind: SourceErrorKind) -> SourceError {
        SourceError {
            source_label: self.label.clone(),
            path,
            kind,
        }
    }
}

impl PackSource for BoundedPackSource {
    fn label(&self) -> &str {
        &self.label
    }

    fn path(&self) -> Option<&Path> {
        Some(&self.root)
    }

    fn list(&self) -> Result<Vec<RelPath>, SourceError> {
        DirectorySource::new(&self.root).list()
    }

    fn read(&self, path: &RelPath) -> Result<Vec<u8>, SourceError> {
        let limit = byte_limit_for_path(path);
        let segments: Vec<&str> = path.segments().collect();
        let file = kit_io::open_regular_under_root(&self.root, &segments).map_err(|err| {
            let kind = match err {
                kit_io::RegularOpenError::NotFound => SourceErrorKind::NotFound,
                kit_io::RegularOpenError::Symlink => SourceErrorKind::Symlink,
                kit_io::RegularOpenError::NotRegularFile => SourceErrorKind::NotRegularFile,
                kit_io::RegularOpenError::Io(e) => SourceErrorKind::Io(e.kind()),
            };
            self.error(Some(path.to_string()), kind)
        })?;
        let meta = file
            .metadata()
            .map_err(|e| self.error(Some(path.to_string()), SourceErrorKind::Io(e.kind())))?;
        if meta.len() > limit as u64 {
            return Err(self.error(
                Some(path.to_string()),
                SourceErrorKind::Container(Arc::new(BoundedReadError {
                    path: path.to_string(),
                    observed_bytes: meta.len(),
                    limit_bytes: limit,
                })),
            ));
        }

        let initial_cap = usize::try_from(meta.len()).unwrap_or(limit).min(limit);
        let mut bytes = Vec::with_capacity(initial_cap);
        let mut limited = file.take((limit as u64).saturating_add(1));
        limited
            .read_to_end(&mut bytes)
            .map_err(|e| self.error(Some(path.to_string()), SourceErrorKind::Io(e.kind())))?;
        if bytes.len() > limit {
            return Err(self.error(
                Some(path.to_string()),
                SourceErrorKind::Container(Arc::new(BoundedReadError {
                    path: path.to_string(),
                    observed_bytes: bytes.len() as u64,
                    limit_bytes: limit,
                })),
            ));
        }
        Ok(bytes)
    }
}
