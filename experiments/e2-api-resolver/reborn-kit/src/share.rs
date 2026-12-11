//! The shareability guard (E6), generalized from PSIV's `mod check` audit:
//! a `Base` pack is never shareable, an overlay that copies a root file
//! byte for byte is refused, and replaced root assets or wholesale array
//! replacements are surfaced as notes the author must attest to.

use crate::discovery::{Pack, file_error};
use crate::error::KitError;
use crate::json::{JsonPointer, Node, NodeKind};
use crate::loader::{ASSETS_DIR, Content, PATCHES_DIR};
use crate::manifest::{GameExt, PackId, PackKind};
use crate::schema::ContentSchema;
use crate::source::{RelPath, SourceError, SourceMap};
use crate::spec::RecordKey;

/// Something an author must know before sharing a pack.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ShareNotice {
    /// `assets/<path>` is byte-for-byte the root's file (a leak; refused).
    IdenticalRootAsset {
        /// Asset path.
        path: RelPath,
    },
    /// `assets/<path>` replaces a root file (share only original work).
    ReplacedRootAsset {
        /// Asset path.
        path: RelPath,
    },
    /// A merge patch replaces a non-empty root array wholesale.
    WholeRootArray {
        /// Table name.
        table: &'static str,
        /// Record key.
        key: RecordKey,
        /// Field inside the record.
        pointer: JsonPointer,
    },
}

impl ShareNotice {
    /// Whether this notice blocks sharing (an unmodified root copy).
    #[must_use]
    pub const fn is_warning(&self) -> bool {
        matches!(self, Self::IdenticalRootAsset { .. })
    }
}

/// Why a pack cannot be shared.
#[derive(Debug)]
#[non_exhaustive]
pub enum ShareError {
    /// `Base` packs hold the game's own data and are never shareable.
    BaseKind {
        /// Pack id.
        id: PackId,
    },
    /// The audit compares overlays against a root; this pack is not one.
    NotAnOverlay {
        /// Pack id.
        id: PackId,
        /// Its kind.
        kind: PackKind,
    },
    /// Blocking notices (root copies).
    Leaks(Vec<ShareNotice>),
    /// A file could not be read or parsed.
    Read(KitError),
}

/// Audits `overlay` against the `root` it was authored for; `root_content`
/// is `root` loaded alone.
pub fn audit_shareability<Ext: GameExt>(
    schema: &ContentSchema,
    overlay: &Pack<Ext>,
    root: &Pack<Ext>,
    root_content: &Content,
    sources: &mut SourceMap,
) -> Result<Vec<ShareNotice>, KitError> {
    let mut notices = Vec::new();
    let files = overlay.source.list().map_err(source_error)?;
    for path in files {
        if let Some(target) = path.strip_dir(ASSETS_DIR) {
            let Ok(root_bytes) = root.source.read(&target) else {
                continue;
            };
            let bytes = overlay.source.read(&path).map_err(source_error)?;
            notices.push(if bytes == root_bytes {
                ShareNotice::IdenticalRootAsset { path: target }
            } else {
                ShareNotice::ReplacedRootAsset { path: target }
            });
        } else if let Some(target) = path.strip_dir(PATCHES_DIR) {
            let Some(spec) = schema.owner(&target) else {
                continue;
            };
            let (_, node) = sources
                .parse(overlay.source.as_ref(), &path)
                .map_err(file_error)?;
            let Some(records) = root_content.records.get(spec.name) else {
                continue;
            };
            for member in node.as_object().unwrap_or_default() {
                let Ok(key) = RecordKey::parse(&member.key, &spec.key_kinds()) else {
                    continue;
                };
                let (Some(base), NodeKind::Object(_)) = (records.get(&key), &member.value.kind)
                else {
                    continue;
                };
                if member
                    .value
                    .as_object()
                    .is_some_and(|m| m.iter().any(|x| x.key.starts_with('$')))
                {
                    continue;
                }
                whole_arrays(&member.value, base, &JsonPointer::root(), &mut |pointer| {
                    notices.push(ShareNotice::WholeRootArray {
                        table: spec.name,
                        key: key.clone(),
                        pointer,
                    });
                });
            }
        }
    }
    Ok(notices)
}

/// [`audit_shareability`], refusing `Base` packs and blocking notices.
/// Returns the non-blocking notes on success.
pub fn ensure_shareable<Ext: GameExt>(
    schema: &ContentSchema,
    pack: &Pack<Ext>,
    root: &Pack<Ext>,
    root_content: &Content,
    sources: &mut SourceMap,
) -> Result<Vec<ShareNotice>, ShareError> {
    let id = pack.manifest.id.clone();
    match pack.manifest.kind {
        PackKind::Base => return Err(ShareError::BaseKind { id }),
        PackKind::Overlay => {}
        kind => return Err(ShareError::NotAnOverlay { id, kind }),
    }
    let notices =
        audit_shareability(schema, pack, root, root_content, sources).map_err(ShareError::Read)?;
    let (leaks, notes): (Vec<_>, Vec<_>) = notices.into_iter().partition(ShareNotice::is_warning);
    if leaks.is_empty() {
        Ok(notes)
    } else {
        Err(ShareError::Leaks(leaks))
    }
}

fn whole_arrays(patch: &Node, base: &Node, at: &JsonPointer, out: &mut impl FnMut(JsonPointer)) {
    match (&patch.kind, &base.kind) {
        (NodeKind::Object(members), NodeKind::Object(_)) => {
            for m in members {
                if let Some(b) = base.get(&m.key) {
                    whole_arrays(&m.value, b, &at.child(&m.key), out);
                }
            }
        }
        (NodeKind::Array(_), NodeKind::Array(items)) if !items.is_empty() => out(at.clone()),
        _ => {}
    }
}

fn source_error(e: SourceError) -> KitError {
    KitError::new(crate::error::ErrorKind::Source(e), None)
}
