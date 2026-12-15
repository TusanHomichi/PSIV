//! File identity, code-set fingerprints, pack enumeration/fingerprints, and
//! preflight/postflight identity stability checks.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{EvidenceError, path_to_utf8};

/// Canonical on-disk identity of a regular file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileIdentity {
    pub path: String,
    pub sha256: String,
    pub device: u64,
    pub inode: u64,
    pub size: u64,
    pub mtime_ns: i64,
    pub ctime_ns: i64,
}

/// Standard four-file code set pinned before and after a native tape replay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodePaths {
    pub extension: PathBuf,
    pub driver: PathBuf,
    pub verifier: PathBuf,
    pub godot: PathBuf,
}

impl CodePaths {
    /// Fingerprint all four standard code files in deterministic order.
    pub fn collect(&self) -> Result<CodeIdentity, EvidenceError> {
        Ok(CodeIdentity {
            extension: file_identity(&self.extension)?,
            driver: file_identity(&self.driver)?,
            verifier: file_identity(&self.verifier)?,
            godot: file_identity(&self.godot)?,
        })
    }

    /// Collect as a sorted map suitable for `code_identity_before`/`after`.
    pub fn collect_map(&self) -> Result<BTreeMap<String, FileIdentity>, EvidenceError> {
        Ok(self.collect()?.into_map())
    }
}

/// Typed identities for the standard four code files of a native tape replay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodeIdentity {
    pub extension: FileIdentity,
    pub driver: FileIdentity,
    pub verifier: FileIdentity,
    pub godot: FileIdentity,
}

impl CodeIdentity {
    /// Project to the sorted key map stored in `TapeReceipt`.
    #[must_use]
    pub fn into_map(self) -> BTreeMap<String, FileIdentity> {
        let mut map = BTreeMap::new();
        map.insert("extension".to_owned(), self.extension);
        map.insert("driver".to_owned(), self.driver);
        map.insert("verifier".to_owned(), self.verifier);
        map.insert("godot".to_owned(), self.godot);
        map
    }
}

/// Complete deterministic fingerprint of a resolved runtime pack directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackFingerprint {
    pub root: String,
    pub manifest_sha256: String,
    pub entries: BTreeMap<String, String>,
}

/// Streaming SHA-256 hex digest of a regular file, reusing
/// [`crate::run_root::sha256_file`].
pub fn sha256_file(path: &Path) -> Result<String, EvidenceError> {
    crate::run_root::sha256_file(path).map_err(EvidenceError::from)
}

/// SHA-256 hex digest of an optional regular artifact file: returns `Ok(None)`
/// only when `path` does not exist, and fails closed on symlinks, directories,
/// special files, or read errors.
pub fn optional_sha256_file(path: &Path) -> Result<Option<String>, EvidenceError> {
    crate::scan::Scan::Complete.optional_sha256_file(path)
}

impl crate::scan::Scan<'_> {
    pub(crate) fn optional_sha256_file(self, path: &Path) -> Result<Option<String>, EvidenceError> {
        self.check().map_err(EvidenceError::new)?;
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(EvidenceError::new(format!(
                        "refusing symbolic link artifact {}",
                        path.display()
                    )));
                }
                if !meta.is_file() {
                    return Err(EvidenceError::new(format!(
                        "refusing non-regular artifact {}",
                        path.display()
                    )));
                }
                self.sha256_file(path)
                    .map(Some)
                    .map_err(EvidenceError::from)
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(EvidenceError::new(format!(
                "cannot inspect {}: {error}",
                path.display()
            ))),
        }
    }
}

/// Resolve `path` strictly (`canonicalize`), inspect its metadata, and stream
/// its SHA-256 digest from the same open regular file handle.
pub fn file_identity(path: &Path) -> Result<FileIdentity, EvidenceError> {
    crate::scan::Scan::Complete.file_identity(path)
}

impl crate::scan::Scan<'_> {
    pub(crate) fn file_identity(self, path: &Path) -> Result<FileIdentity, EvidenceError> {
        self.check().map_err(EvidenceError::new)?;
        let canonical = fs::canonicalize(path).map_err(|error| {
            EvidenceError::new(format!("cannot resolve {}: {error}", path.display()))
        })?;
        let canonical_utf8 = path_to_utf8(&canonical)?.to_owned();
        let file = crate::run_root::open_input(&canonical).map_err(|error| {
            EvidenceError::new(format!("cannot open {}: {error}", canonical.display()))
        })?;
        let meta = file.metadata().map_err(|error| {
            EvidenceError::new(format!("cannot stat {}: {error}", canonical.display()))
        })?;
        if !meta.is_file() {
            return Err(EvidenceError::new(format!(
                "{} is not a regular file",
                canonical.display()
            )));
        }
        let (device, inode, size, mtime_ns, ctime_ns) = extract_stat_fields(&meta, &canonical)?;
        let sha256 = kit_oracle::sha256_reader(self.reader(file)).map_err(|error| {
            EvidenceError::new(format!("cannot hash {}: {error}", canonical.display()))
        })?;
        Ok(FileIdentity {
            path: canonical_utf8,
            sha256,
            device,
            inode,
            size,
            mtime_ns,
            ctime_ns,
        })
    }
}

/// Fingerprint an arbitrary collection of named code files into a sorted map.
pub fn collect_file_identities<'a, I>(
    paths: I,
) -> Result<BTreeMap<String, FileIdentity>, EvidenceError>
where
    I: IntoIterator<Item = (&'a str, &'a Path)>,
{
    let mut map = BTreeMap::new();
    for (name, path) in paths {
        let identity = file_identity(path)?;
        if map.insert(name.to_owned(), identity).is_some() {
            return Err(EvidenceError::new(format!(
                "duplicate code identity key {name:?}"
            )));
        }
    }
    Ok(map)
}

/// Resolve a runtime pack directory and return the SHA-256 of its regular
/// non-symlink `manifest.json`, failing closed if `pack` is not a directory or
/// lacks a regular `manifest.json`.
pub fn pack_manifest_sha256(pack: &Path) -> Result<String, EvidenceError> {
    crate::scan::Scan::Complete.pack_manifest_sha256(pack)
}

impl crate::scan::Scan<'_> {
    pub(crate) fn pack_manifest_sha256(self, pack: &Path) -> Result<String, EvidenceError> {
        self.check().map_err(EvidenceError::new)?;
        let canonical = resolve_pack_dir(pack)?;
        let manifest = canonical.join("manifest.json");
        let meta = match fs::symlink_metadata(&manifest) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(EvidenceError::new(format!(
                    "pack lacks manifest.json: {}",
                    canonical.display()
                )));
            }
            Err(error) => {
                return Err(EvidenceError::new(format!(
                    "cannot inspect {}: {error}",
                    manifest.display()
                )));
            }
        };
        if meta.file_type().is_symlink() {
            return Err(EvidenceError::new(format!(
                "refusing symbolic link manifest inside pack: {}",
                manifest.display()
            )));
        }
        if !meta.is_file() {
            return Err(EvidenceError::new(format!(
                "pack lacks manifest.json: {}",
                canonical.display()
            )));
        }
        self.sha256_file(&manifest).map_err(EvidenceError::from)
    }
}

/// Resolve a runtime pack directory, validate `manifest.json`, and enumerate
/// and fingerprint every regular file in sorted `/`-separated relative order.
///
/// Fails closed on any symbolic link or non-regular entry inside the pack tree,
/// matching `run_root::snapshot_tree`.
pub fn pack_fingerprint(pack: &Path) -> Result<PackFingerprint, EvidenceError> {
    crate::scan::Scan::Complete.pack_fingerprint(pack)
}

impl crate::scan::Scan<'_> {
    pub(crate) fn pack_fingerprint(self, pack: &Path) -> Result<PackFingerprint, EvidenceError> {
        self.check().map_err(EvidenceError::new)?;
        let canonical = resolve_pack_dir(pack)?;
        let root = path_to_utf8(&canonical)?.to_owned();
        let manifest_sha256 = self.pack_manifest_sha256(&canonical)?;
        let mut entries = BTreeMap::new();
        collect_pack_entries(self, &canonical, &canonical, &mut entries)?;
        Ok(PackFingerprint {
            root,
            manifest_sha256,
            entries,
        })
    }
}

/// One side (preflight or postflight) of the four replay identity axes
/// compared by [`identities_stable`].
#[derive(Debug, PartialEq, Eq)]
pub struct IdentitySnapshot<'a, C, G> {
    pub code: &'a C,
    pub source: &'a G,
    pub pack_manifest_sha256: &'a str,
    pub tape_sha256: &'a str,
}

impl<C, G> Clone for IdentitySnapshot<'_, C, G> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<C, G> Copy for IdentitySnapshot<'_, C, G> {}

/// Whether all four preflight/postflight identity axes remained identical across
/// a native tape replay.
#[must_use]
pub fn identities_stable<C: PartialEq, G: PartialEq>(
    before: &IdentitySnapshot<'_, C, G>,
    after: &IdentitySnapshot<'_, C, G>,
) -> bool {
    before == after
}

fn resolve_pack_dir(pack: &Path) -> Result<PathBuf, EvidenceError> {
    let canonical = fs::canonicalize(pack).map_err(|error| {
        EvidenceError::new(format!("cannot resolve pack {}: {error}", pack.display()))
    })?;
    let meta = fs::metadata(&canonical).map_err(|error| {
        EvidenceError::new(format!("cannot stat pack {}: {error}", canonical.display()))
    })?;
    if !meta.is_dir() {
        return Err(EvidenceError::new(format!(
            "pack is not a directory: {}",
            canonical.display()
        )));
    }
    Ok(canonical)
}

fn collect_pack_entries(
    scan: crate::scan::Scan<'_>,
    pack_root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), EvidenceError> {
    let mut children = Vec::new();
    let reader = fs::read_dir(dir).map_err(|error| {
        EvidenceError::new(format!(
            "cannot list pack directory {}: {error}",
            dir.display()
        ))
    })?;
    for entry in reader {
        scan.check().map_err(EvidenceError::new)?;
        let entry = entry.map_err(|error| {
            EvidenceError::new(format!(
                "cannot read pack directory {}: {error}",
                dir.display()
            ))
        })?;
        children.push(entry.path());
    }
    children.sort();
    for child in children {
        scan.check().map_err(EvidenceError::new)?;
        let meta = fs::symlink_metadata(&child).map_err(|error| {
            EvidenceError::new(format!("cannot inspect {}: {error}", child.display()))
        })?;
        if meta.file_type().is_symlink() {
            return Err(EvidenceError::new(format!(
                "refusing symbolic link inside pack tree: {}",
                child.display()
            )));
        }
        if meta.is_dir() {
            collect_pack_entries(scan, pack_root, &child, out)?;
        } else if meta.is_file() {
            let rel = child.strip_prefix(pack_root).map_err(|error| {
                EvidenceError::new(format!(
                    "cannot compute pack-relative path for {}: {error}",
                    child.display()
                ))
            })?;
            let rel_utf8 = path_to_utf8(rel)?.replace('\\', "/");
            let digest = scan.sha256_file(&child)?;
            out.insert(rel_utf8, digest);
        } else {
            return Err(EvidenceError::new(format!(
                "refusing non-regular entry inside pack tree: {}",
                child.display()
            )));
        }
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn extract_stat_fields(
    meta: &fs::Metadata,
    path: &Path,
) -> Result<(u64, u64, u64, i64, i64), EvidenceError> {
    use std::os::unix::fs::MetadataExt;
    let mtime_ns = meta
        .mtime()
        .checked_mul(1_000_000_000)
        .and_then(|secs| secs.checked_add(meta.mtime_nsec()))
        .ok_or_else(|| EvidenceError::new(format!("mtime_ns overflow for {}", path.display())))?;
    let ctime_ns = meta
        .ctime()
        .checked_mul(1_000_000_000)
        .and_then(|secs| secs.checked_add(meta.ctime_nsec()))
        .ok_or_else(|| EvidenceError::new(format!("ctime_ns overflow for {}", path.display())))?;
    Ok((meta.dev(), meta.ino(), meta.size(), mtime_ns, ctime_ns))
}

#[cfg(not(unix))]
pub(crate) fn extract_stat_fields(
    _meta: &fs::Metadata,
    path: &Path,
) -> Result<(u64, u64, u64, i64, i64), EvidenceError> {
    Err(EvidenceError::new(format!(
        "POSIX file identity metadata unavailable on this platform for {}",
        path.display()
    )))
}
