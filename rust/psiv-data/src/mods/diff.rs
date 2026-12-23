//! Exporting a shareable overlay by diffing an edited pack against the root
//! it was edited from (`psiv-pack mod diff`), and the shareability audit
//! `psiv-pack mod check` prints.
//!
//! Both are the kit's: a changed document becomes its sparse patch
//! ([`super::patching`]), a new family member (a new map) its whole file
//! under `patches/`, any other new or changed file an asset. The export is
//! then loaded over the root and run through [`ensure_shareable`] before a
//! byte is written, so a refused or unloadable export never replaces an
//! earlier one.

use super::catalog::open_root;
use super::ext::PsivExt;
use super::patching::{added_doc_json, diff_doc_json};
use super::spec::content_spec;
use super::{
    MOD_ASSETS_DIR, MOD_MANIFEST_FILE, MOD_PATCHES_DIR, ModError, PsivManifest,
    reject_overlapping_output,
};
use crate::manifest::MANIFEST_NAME;
use kit_diag::SourceMap;
use kit_pack::share::{Derived, ShareError, ShareNotice, audit_shareability, ensure_shareable};
use kit_pack::{
    DirectorySource, LoadOptions, MemorySource, OpenPack, PackKind, PackSource, RelPath, load,
    open_pack,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::Arc;

/// Whether [`diff_packs`] may export content derived from the root.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiffOptions {
    /// When `false` (the default) the export is refused if it would carry
    /// a replaced root asset, a whole non-empty root list or table, or a
    /// resized root grid. Set `true` (`--allow-derived`) only for private
    /// local edits, or to attest the replaced content is original work.
    pub allow_derived: bool,
}

/// What [`diff_packs`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffSummary {
    /// Pack paths written under `patches/`.
    pub patches: Vec<String>,
    /// Pack paths written under `assets/`.
    pub assets: Vec<String>,
    /// Root-derived content exported under `allow_derived` (always empty
    /// for a strict export).
    pub derived_items: Vec<String>,
}

/// One shareability finding about an overlay, worded for its author.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareabilityNotice(pub ShareNotice);

impl ShareabilityNotice {
    /// Whether the finding is an unmodified copy of the root's content
    /// (always refused on export) rather than content to attest.
    #[must_use]
    pub const fn is_warning(&self) -> bool {
        self.0.is_leak()
    }
}

fn at(path: &[kit_pack::error::Seg]) -> String {
    path.iter().map(ToString::to_string).collect()
}

impl fmt::Display for ShareabilityNotice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            ShareNotice::IdenticalRootAsset { path } => write!(
                f,
                "{MOD_ASSETS_DIR}/{path} is byte for byte the root's file; remove untouched root files before sharing"
            ),
            ShareNotice::CopiedRootMember { path, of } => write!(
                f,
                "{MOD_PATCHES_DIR}/{path} copies the root's {of}; add original content under a new name"
            ),
            ShareNotice::ReplacedRootAsset { path } => write!(
                f,
                "{MOD_ASSETS_DIR}/{path} replaces a root asset; share it only if it is original art or audio"
            ),
            ShareNotice::WholeRootList { file, path } => write!(
                f,
                "{file} replaces the whole root list {}; use a sparse patch, or keep it private unless it is entirely original",
                at(path)
            ),
            ShareNotice::WholeRootTable { file, path } => write!(
                f,
                "{file} replaces the whole root table {}; patch rows by key, or keep it private unless it is entirely original",
                at(path)
            ),
            ShareNotice::ResizedRootGrid { file, path } => write!(
                f,
                "{file} resizes the root grid {}; keep it private unless it is entirely original",
                at(path)
            ),
            other => write!(f, "{other:?}"),
        }
    }
}

fn open_dir(
    dir: &Path,
    owner: &str,
    sources: &mut SourceMap,
) -> Result<OpenPack<PsivExt>, ModError> {
    open_pack::<PsivExt>(Arc::new(DirectorySource::new(dir)), sources)
        .map_err(|e| ModError::from_kit(&e, owner, sources))
}

fn list(dir: &Path, owner: &str) -> Result<Vec<RelPath>, ModError> {
    DirectorySource::new(dir)
        .list()
        .map_err(|e| ModError::new(owner, dir.display().to_string(), e.to_string()))
}

/// The pack's index (`manifest.json`) and descriptor (`mod.json`) are the
/// builder's; a load derives them again, so an export never carries them.
fn builder_owned(path: &RelPath) -> bool {
    matches!(path.as_str(), MANIFEST_NAME | MOD_MANIFEST_FILE)
}

/// `manifest` with what it leaves unset taken from the `mod.json` an
/// earlier export wrote to `out_mod`, so re-exporting keeps relations,
/// credits and the entry point.
fn merged(manifest: &PsivManifest, out_mod: &Path) -> PsivManifest {
    let mut merged = manifest.clone();
    let mut sources = SourceMap::new();
    let Ok(existing) = open_dir(out_mod, manifest.id.as_str(), &mut sources) else {
        return merged;
    };
    let existing = existing.manifest;
    if merged.relations == kit_pack::manifest::Relations::default() {
        merged.relations = existing.relations;
    }
    if merged.authors.is_empty() {
        merged.authors = existing.authors;
    }
    if merged.description.is_none() {
        merged.description = existing.description;
    }
    if merged.capabilities.is_empty() {
        merged.capabilities = existing.capabilities;
    }
    let (new, old) = (&merged.game, existing.game);
    let suppress = new.suppress_retail_triggers() || old.suppress_retail_triggers();
    let entry_map = new.entry_map().or_else(|| old.entry_map());
    let entry_spawn = if new.entry_map().is_none() || new.entry_map() == old.entry_map() {
        new.entry_spawn().or_else(|| old.entry_spawn())
    } else {
        new.entry_spawn()
    };
    if let Ok(kept) = PsivExt::new(entry_map, entry_spawn) {
        merged.game = kept.with_suppress_retail_triggers(suppress);
    }
    merged
}

fn read(dir: &Path, path: &RelPath, owner: &str) -> Result<Vec<u8>, ModError> {
    fs::read(dir.join(path.as_str()))
        .map_err(|e| ModError::new(owner, path.as_str(), format!("read failed: {e}")))
}

fn json(bytes: &[u8], path: &RelPath, owner: &str, which: &str) -> Result<Value, ModError> {
    serde_json::from_slice(bytes)
        .map_err(|e| ModError::new(owner, path.as_str(), format!("{which} JSON invalid: {e}")))
}

fn pretty(value: &impl serde::Serialize, path: &str, owner: &str) -> Result<Vec<u8>, ModError> {
    let mut text = serde_json::to_string_pretty(value)
        .map_err(|e| ModError::new(owner, path, format!("encode failed: {e}")))?;
    text.push('\n');
    Ok(text.into_bytes())
}

/// The overlay's files, staged in memory.
struct Staged {
    patches: Vec<(RelPath, Vec<u8>)>,
    assets: Vec<(RelPath, Vec<u8>)>,
}

fn stage(base: &Path, edited: &Path, owner: &str) -> Result<Staged, ModError> {
    let base_files: BTreeSet<RelPath> = list(base, owner)?.into_iter().collect();
    let edited_files = list(edited, owner)?;
    let kept: BTreeSet<&RelPath> = edited_files.iter().collect();
    if let Some(gone) = base_files
        .iter()
        .find(|p| !builder_owned(p) && !kept.contains(p))
    {
        return Err(ModError::new(
            owner,
            gone.as_str(),
            "an export cannot delete a root file; remove the row or entry that uses it instead",
        ));
    }
    let mut staged = Staged {
        patches: Vec::new(),
        assets: Vec::new(),
    };
    // Assets first: a document's shorthand may depend on which art the
    // export replaces (a live palette needs its index image).
    let mut documents = Vec::new();
    for path in edited_files.iter().filter(|p| !builder_owned(p)) {
        let bytes = read(edited, path, owner)?;
        let base_bytes = if base_files.contains(path) {
            Some(read(base, path, owner)?)
        } else {
            None
        };
        if base_bytes.as_ref() == Some(&bytes) {
            continue;
        }
        if content_spec().owner(path).is_some() {
            documents.push((path, bytes, base_bytes));
        } else {
            staged.assets.push((path.clone(), bytes));
        }
    }
    // The export is layer 1 over the root's layer 0, as a load of it sees
    // the assets.
    let assets: BTreeMap<RelPath, usize> = base_files
        .iter()
        .filter(|p| content_spec().owner(p).is_none())
        .map(|p| (p.clone(), 0))
        .chain(staged.assets.iter().map(|(p, _)| (p.clone(), 1)))
        .collect();
    for (path, bytes, base_bytes) in documents {
        let edited_value = json(&bytes, path, owner, "edited")?;
        let Some(base_bytes) = base_bytes else {
            // A new family member: the file whole, as a mod writes it.
            let added = added_doc_json(path.as_str(), &edited_value)
                .map_err(|e| ModError::new(owner, path.as_str(), e.detail))?;
            staged
                .patches
                .push((path.clone(), pretty(&added, path.as_str(), owner)?));
            continue;
        };
        let base_value = json(&base_bytes, path, owner, "base")?;
        let patch = diff_doc_json(path.as_str(), &base_value, &edited_value, 1, &assets)
            .map_err(|e| ModError::new(owner, path.as_str(), e.detail))?;
        if let Some(patch) = patch {
            staged
                .patches
                .push((path.clone(), pretty(&patch, path.as_str(), owner)?));
        }
    }
    Ok(staged)
}

/// Diffs `edited_pack` against the root pack `base_pack` and writes the
/// overlay `manifest` describes to `out_mod`: sparse patches for changed
/// documents, new maps and assets whole, nothing unchanged.
///
/// Fields `manifest` leaves unset keep the values of the `mod.json` an
/// earlier export wrote to `out_mod`. The previous `patches/` and
/// `assets/` are replaced only once the new export loads over the root
/// and passes the shareability guard.
///
/// # Errors
///
/// The manifest is not an overlay's, a pack does not open, a file cannot
/// be read, diffed or written, the export does not load over the root, or
/// the guard refuses it.
pub fn diff_packs(
    base_pack: &Path,
    edited_pack: &Path,
    out_mod: &Path,
    manifest: &PsivManifest,
    options: DiffOptions,
) -> Result<DiffSummary, ModError> {
    let owner = manifest.id.as_str();
    if manifest.kind != PackKind::Overlay {
        return Err(ModError::new(
            owner,
            MOD_MANIFEST_FILE,
            format!(
                "an export is an overlay, not a {} pack",
                manifest.kind.as_str()
            ),
        ));
    }
    let manifest = merged(manifest, out_mod);
    reject_overlapping_output(out_mod, base_pack, "base pack", owner)?;
    reject_overlapping_output(out_mod, edited_pack, "edited pack", owner)?;

    let mut sources = SourceMap::new();
    let root = open_root(base_pack, &mut sources)?;
    let staged = stage(base_pack, edited_pack, owner)?;
    let manifest_bytes = pretty(&manifest, MOD_MANIFEST_FILE, owner)?;

    let mut memory = MemorySource::new(out_mod.display().to_string());
    memory.insert(MOD_MANIFEST_FILE, manifest_bytes.clone());
    for (path, bytes) in &staged.patches {
        memory.insert(path.under(MOD_PATCHES_DIR).as_str(), bytes.clone());
    }
    for (path, bytes) in &staged.assets {
        memory.insert(path.under(MOD_ASSETS_DIR).as_str(), bytes.clone());
    }
    let overlay = open_pack::<PsivExt>(Arc::new(memory), &mut sources)
        .map_err(|e| ModError::from_kit(&e, owner, &sources))?;

    let spec = content_spec();
    let options_off = LoadOptions::default();
    load(spec, &[&root, &overlay], &options_off, &mut sources)
        .map_err(|report| ModError::from_report(&report, owner, &sources))?;
    let mut root_content = load(spec, &[&root], &options_off, &mut sources)
        .map_err(|report| ModError::from_report(&report, owner, &sources))?;
    let derived = if options.allow_derived {
        Derived::Allow
    } else {
        Derived::Refuse
    };
    let notes = ensure_shareable(
        spec,
        &overlay,
        &root,
        &mut root_content,
        derived,
        &mut sources,
    )
    .map_err(|error| share_error(&error, owner, &sources))?;

    write(out_mod, owner, &staged, &manifest_bytes)?;
    Ok(DiffSummary {
        patches: staged
            .patches
            .iter()
            .map(|(p, _)| p.as_str().to_owned())
            .collect(),
        assets: staged
            .assets
            .iter()
            .map(|(p, _)| p.as_str().to_owned())
            .collect(),
        derived_items: notes
            .into_iter()
            .filter(ShareNotice::is_derived)
            .map(|n| ShareabilityNotice(n).to_string())
            .collect(),
    })
}

fn share_error(error: &ShareError, owner: &str, sources: &SourceMap) -> ModError {
    match error {
        ShareError::Refused { notices, .. } => {
            let mut detail = String::from("refusing to export content derived from the root:");
            for notice in notices {
                detail.push_str("\n  - ");
                detail.push_str(&ShareabilityNotice(notice.clone()).to_string());
            }
            if notices.iter().any(ShareNotice::is_derived) {
                detail.push_str(
                    "\n  help: pass `--allow-derived` only for a private export, or to attest the content is original",
                );
            }
            ModError::new(owner, MOD_PATCHES_DIR, detail)
        }
        ShareError::Read(error) => ModError::from_kit(error, owner, sources),
        other => ModError::new(owner, MOD_MANIFEST_FILE, format!("{other:?}")),
    }
}

fn write(out_mod: &Path, owner: &str, staged: &Staged, manifest: &[u8]) -> Result<(), ModError> {
    let fail = |file: &str, what: &str, e: std::io::Error| {
        ModError::new(owner, file, format!("{what}: {e}"))
    };
    fs::create_dir_all(out_mod)
        .map_err(|e| fail(&out_mod.display().to_string(), "mkdir failed", e))?;
    for (dir, files) in [
        (MOD_PATCHES_DIR, &staged.patches),
        (MOD_ASSETS_DIR, &staged.assets),
    ] {
        let root = out_mod.join(dir);
        if root.exists() {
            fs::remove_dir_all(&root)
                .map_err(|e| fail(dir, "could not clear the previous export", e))?;
        }
        fs::create_dir_all(&root).map_err(|e| fail(dir, "mkdir failed", e))?;
        for (path, bytes) in files {
            let dst = root.join(path.as_str());
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| fail(path.as_str(), "mkdir failed", e))?;
            }
            fs::write(&dst, bytes).map_err(|e| fail(path.as_str(), "write failed", e))?;
        }
    }
    fs::write(out_mod.join(MOD_MANIFEST_FILE), manifest)
        .map_err(|e| fail(MOD_MANIFEST_FILE, "write failed", e))
}

/// Audits the overlay at `mod_dir` against the root pack at `base_pack`
/// (`psiv-pack mod check`): unmodified root copies are warnings, content
/// derived from the root is a note. Never refuses a mod.
///
/// # Errors
///
/// A pack does not open, the root does not load, or a patch does not parse.
pub fn audit_mod_shareability(
    base_pack: &Path,
    mod_dir: &Path,
) -> Result<Vec<ShareabilityNotice>, ModError> {
    let owner = mod_dir.display().to_string();
    let mut sources = SourceMap::new();
    let root = open_root(base_pack, &mut sources)?;
    let overlay = open_dir(mod_dir, &owner, &mut sources)?;
    let owner = overlay.manifest.id.as_str();
    let spec = content_spec();
    let mut root_content = load(spec, &[&root], &LoadOptions::default(), &mut sources)
        .map_err(|report| ModError::from_report(&report, owner, &sources))?;
    let notices = audit_shareability(spec, &overlay, &root, &mut root_content, &mut sources)
        .map_err(|e| ModError::from_kit(&e, owner, &sources))?;
    Ok(notices.into_iter().map(ShareabilityNotice).collect())
}
