//! Deterministic source fingerprinting and path display for `oracle/host/`.

use std::fmt::{self, Write as _};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::error::HostBinaryError;

/// Prefix separating the v1 fingerprint domain from any future scheme change.
pub const FINGERPRINT_SCHEME: &[u8] = b"psiv-oracle-host-v1\0";

/// File extensions included in the host source fingerprint.
pub const SOURCE_EXTENSIONS: [&str; 2] = ["c", "h"];

/// Validated lowercase 64-character SHA-256 fingerprint of the host sources.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct SourceFingerprint(String);

impl SourceFingerprint {
    /// Validate a 64-character lowercase hexadecimal SHA-256 digest.
    pub fn parse(value: impl AsRef<str>) -> Result<Self, HostBinaryError> {
        let value = value.as_ref();
        if value.len() != 64
            || !value
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        {
            return Err(HostBinaryError::InvalidRequest(format!(
                "invalid source fingerprint: expected 64 lowercase hex digits, got {value:?}"
            )));
        }
        Ok(Self(value.to_owned()))
    }

    /// Borrow the lowercase hex digest string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl AsRef<str> for SourceFingerprint {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for SourceFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl PartialEq<str> for SourceFingerprint {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for SourceFingerprint {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

/// Find the enclosing PSIV repository root starting from `start`, identified
/// by the presence of `oracle/host/` and `rust/Cargo.toml`.
#[must_use]
pub fn repo_root_from(start: &Path) -> Option<PathBuf> {
    let start = std::path::absolute(start).unwrap_or_else(|_| start.to_path_buf());
    for ancestor in start.ancestors() {
        if ancestor.join(super::DEFAULT_HOST_DIR_REL).is_dir()
            && ancestor.join("rust/Cargo.toml").is_file()
        {
            return Some(fs::canonicalize(ancestor).unwrap_or_else(|_| ancestor.to_path_buf()));
        }
    }
    None
}

/// The repository root: walks up from the current working directory first (so
/// a packaged Nix or prebuilt binary invoked inside any checkout resolves that
/// checkout rather than its build sandbox), falling back to the compile-time
/// `CARGO_MANIFEST_DIR` ancestor.
#[must_use]
pub fn repo_root() -> PathBuf {
    if let Ok(cwd) = std::env::current_dir()
        && let Some(root) = repo_root_from(&cwd)
    {
        return root;
    }
    let raw = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("psiv-oracle lives under <repo>/rust/psiv-oracle")
        .to_path_buf();
    fs::canonicalize(&raw).unwrap_or(raw)
}

/// Resolve `path` as far as its longest existing ancestor (matching Python's
/// `Path.resolve()` for paths whose leaf does not exist yet).
fn resolve_best_effort(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(canon) = fs::canonicalize(&absolute) {
        return canon;
    }
    let mut suffix = Vec::new();
    let mut cursor = absolute.as_path();
    while let Some(name) = cursor.file_name() {
        suffix.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            break;
        };
        if let Ok(mut resolved) = fs::canonicalize(parent) {
            for component in suffix.into_iter().rev() {
                resolved.push(component);
            }
            return resolved;
        }
        cursor = parent;
    }
    absolute
}

/// Format a path for diagnostics: relative to `repo_root` when inside it,
/// otherwise the path itself.
#[must_use]
pub fn display_path(path: &Path, repo_root: Option<&Path>) -> String {
    if let Some(root) = repo_root {
        let resolved_root = resolve_best_effort(root);
        let resolved_path = resolve_best_effort(path);
        if let Ok(rel) = resolved_path.strip_prefix(&resolved_root) {
            return rel.display().to_string();
        }
    }
    path.display().to_string()
}

/// List every `*.c` and `*.h` file directly under `host_dir`, sorted by file
/// name so filesystem iteration order cannot influence hashing.
pub fn host_sources(host_dir: &Path) -> Result<Vec<PathBuf>, HostBinaryError> {
    host_sources_with_root(host_dir, None)
}

pub(crate) fn host_sources_with_root(
    host_dir: &Path,
    root: Option<&Path>,
) -> Result<Vec<PathBuf>, HostBinaryError> {
    if !host_dir.is_dir() {
        return Err(HostBinaryError::NoHostSources {
            host_dir: display_path(host_dir, root),
            detail: "is not a directory".to_owned(),
        });
    }
    let entries = fs::read_dir(host_dir).map_err(|source| HostBinaryError::Io {
        context: format!(
            "reading host source directory {}",
            display_path(host_dir, root)
        ),
        source,
    })?;
    let mut matched: Vec<(String, PathBuf)> = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|source| HostBinaryError::Io {
            context: format!("reading entry in {}", display_path(host_dir, root)),
            source,
        })?;
        let path = entry.path();
        // Follow symlinks just like Python's `Path.is_file()`.
        if !path.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !SOURCE_EXTENSIONS.contains(&ext) {
            continue;
        }
        let name = entry.file_name().into_string().map_err(|_| {
            HostBinaryError::InvalidRequest(format!(
                "non-UTF-8 host source filename in {}",
                display_path(host_dir, root)
            ))
        })?;
        matched.push((name, path));
    }
    matched.sort_by(|(a, _), (b, _)| a.cmp(b));
    Ok(matched.into_iter().map(|(_, path)| path).collect())
}

/// SHA-256 fingerprint over every `*.c` and `*.h` file in `host_dir`, sorted by
/// name, hashing each file's name, byte length, and contents behind
/// [`FINGERPRINT_SCHEME`].
pub fn source_fingerprint(host_dir: &Path) -> Result<SourceFingerprint, HostBinaryError> {
    source_fingerprint_with_root(host_dir, None)
}

/// Convenience wrapper for fingerprinting `<root>/oracle/host`.
pub fn source_fingerprint_for_repo(root: &Path) -> Result<SourceFingerprint, HostBinaryError> {
    let host_dir = root.join(super::DEFAULT_HOST_DIR_REL);
    source_fingerprint_with_root(&host_dir, Some(root))
}

pub(crate) fn source_fingerprint_with_root(
    host_dir: &Path,
    root: Option<&Path>,
) -> Result<SourceFingerprint, HostBinaryError> {
    let paths = host_sources_with_root(host_dir, root)?;
    if paths.is_empty() {
        return Err(HostBinaryError::NoHostSources {
            host_dir: display_path(host_dir, root),
            detail: "holds no .c or .h file".to_owned(),
        });
    }
    let mut hasher = Sha256::new();
    hasher.update(FINGERPRINT_SCHEME);
    for path in &paths {
        let name = path.file_name().and_then(|n| n.to_str()).ok_or_else(|| {
            HostBinaryError::InvalidRequest(format!(
                "non-UTF-8 host source filename: {}",
                path.display()
            ))
        })?;
        let data = fs::read(path).map_err(|source| HostBinaryError::Io {
            context: format!("reading host source {}", display_path(path, root)),
            source,
        })?;
        hasher.update(format!("{name}\0{}\0", data.len()).as_bytes());
        hasher.update(&data);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(SourceFingerprint(hex))
}
