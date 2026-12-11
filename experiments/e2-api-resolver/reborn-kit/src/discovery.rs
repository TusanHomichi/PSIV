//! Opening packs and scanning `mods/`.
//!
//! Every candidate under `mods/` ends up in the result: a valid [`Pack`], an
//! `Invalid` entry carrying its typed error (bad `mod.json`, legacy
//! `pack.json`), or an `Ignored` entry with the reason. Nothing is dropped
//! silently, and duplicate ids are left for the resolver to report.

use crate::error::{ErrorKind, KitError};
use crate::json::FileId;
use crate::manifest::{GameExt, LEGACY_MANIFEST_FILES, MANIFEST_FILE, PackManifest};
use crate::source::{
    ContainerFormat, DirSource, FileError, PackSource, RelPath, SourceErrorKind, SourceMap,
};
use std::fs;
use std::path::Path;

/// A pack whose `mod.json` decoded and validated.
pub struct Pack<Ext> {
    /// The descriptor.
    pub manifest: PackManifest<Ext>,
    /// Where its files come from.
    pub source: Box<dyn PackSource>,
    /// The parsed `mod.json` in the source map.
    pub manifest_file: FileId,
}

impl<Ext: std::fmt::Debug> std::fmt::Debug for Pack<Ext> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pack")
            .field("manifest", &self.manifest)
            .field("source", &self.source.label())
            .finish_non_exhaustive()
    }
}

/// Why a `mods/` entry is not a pack (and is therefore not loaded).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IgnoredReason {
    /// A folder with neither `mod.json` nor a legacy descriptor.
    NoDescriptor,
    /// A plain file no registered container format claims.
    UnclaimedFile,
}

/// One entry found under `mods/`.
#[derive(Debug)]
pub enum DiscoveryEntry<Ext> {
    /// A valid pack.
    Pack(Pack<Ext>),
    /// A pack candidate that failed; shown to the player, never loaded.
    Invalid {
        /// Source label (folder or archive path).
        label: String,
        /// The typed failure.
        error: KitError,
    },
    /// Not a pack candidate at all; reported so the player can see why.
    Ignored {
        /// Entry path.
        label: String,
        /// Why it is not a candidate.
        reason: IgnoredReason,
    },
}

/// Opens one pack: lists its files once, requires `mod.json`, rejects legacy
/// descriptor names, and decodes the manifest.
pub fn open_pack<Ext: GameExt>(
    source: Box<dyn PackSource>,
    sources: &mut SourceMap,
) -> Result<Pack<Ext>, KitError> {
    let files = source
        .list()
        .map_err(|e| KitError::new(ErrorKind::Source(e), None))?;
    let manifest_path = RelPath::parse(MANIFEST_FILE).expect("constant path");
    if let Some(legacy) = LEGACY_MANIFEST_FILES
        .iter()
        .find(|name| files.iter().any(|f| f.as_str() == **name))
    {
        return Err(KitError::new(
            ErrorKind::LegacyManifest { found: legacy },
            None,
        ));
    }
    if !files.contains(&manifest_path) {
        return Err(KitError::new(ErrorKind::MissingManifest, None));
    }
    let (file, node) = sources
        .parse(source.as_ref(), &manifest_path)
        .map_err(file_error)?;
    let manifest = PackManifest::<Ext>::from_node(file, &node)?;
    Ok(Pack {
        manifest,
        source,
        manifest_file: file,
    })
}

pub(crate) fn file_error(error: FileError) -> KitError {
    match error {
        FileError::Source(e) => KitError::new(ErrorKind::Source(e), None),
        FileError::Syntax(file, e) => KitError::new(
            ErrorKind::Syntax(e.kind),
            Some(crate::error::Location {
                file,
                span: e.span,
                pointer: crate::json::JsonPointer::root(),
            }),
        ),
    }
}

/// Scans `mods_dir`: each visible folder is a pack candidate, each visible
/// file is offered to `containers`. Entries starting with `.` or `_` are
/// private by convention and skipped. A missing `mods_dir` is empty.
pub fn discover_mods<Ext: GameExt>(
    mods_dir: &Path,
    containers: &[&dyn ContainerFormat],
    sources: &mut SourceMap,
) -> Result<Vec<DiscoveryEntry<Ext>>, KitError> {
    let read = match fs::read_dir(mods_dir) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(KitError::new(
                ErrorKind::Source(crate::source::SourceError {
                    source_label: mods_dir.display().to_string(),
                    path: None,
                    kind: SourceErrorKind::Io(e.kind()),
                }),
                None,
            ));
        }
    };
    let mut paths = read
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| {
            KitError::new(
                ErrorKind::Source(crate::source::SourceError {
                    source_label: mods_dir.display().to_string(),
                    path: None,
                    kind: SourceErrorKind::Io(e.kind()),
                }),
                None,
            )
        })?;
    paths.sort();
    let mut out = Vec::new();
    for path in paths {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        if name.starts_with('.') || name.starts_with('_') {
            continue;
        }
        let label = path.display().to_string();
        if path.is_dir() {
            let has_descriptor = std::iter::once(MANIFEST_FILE)
                .chain(LEGACY_MANIFEST_FILES.iter().copied())
                .any(|f| path.join(f).is_file());
            if !has_descriptor {
                out.push(DiscoveryEntry::Ignored {
                    label,
                    reason: IgnoredReason::NoDescriptor,
                });
                continue;
            }
            out.push(entry_for(Box::new(DirSource::new(&path)), label, sources));
        } else if let Some(format) = containers.iter().find(|c| c.claims(&name)) {
            match format.open(&path) {
                Ok(source) => out.push(entry_for(source, label, sources)),
                Err(e) => out.push(DiscoveryEntry::Invalid {
                    label,
                    error: KitError::new(ErrorKind::Source(e), None),
                }),
            }
        } else {
            out.push(DiscoveryEntry::Ignored {
                label,
                reason: IgnoredReason::UnclaimedFile,
            });
        }
    }
    Ok(out)
}

fn entry_for<Ext: GameExt>(
    source: Box<dyn PackSource>,
    label: String,
    sources: &mut SourceMap,
) -> DiscoveryEntry<Ext> {
    match open_pack(source, sources) {
        Ok(pack) => DiscoveryEntry::Pack(pack),
        Err(error) => DiscoveryEntry::Invalid { label, error },
    }
}
