//! A directory kept equal, by content, to a list of files in another, so a
//! reused Cargo workspace rebuilds exactly what changed.
//!
//! Cargo calls a source current when it is older than the last build that
//! read it. A fresh copy of every file is newer than any build, so everything
//! rebuilds; [`mirror_files`] rewrites only what differs, and an unchanged
//! file keeps the timestamp it had. Its tests are in
//! `rust/psiv-pack/tests/support/input_audit.rs`, beside the input audit that
//! builds from such a tree.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

/// What one listed name is in the source.
#[derive(PartialEq, Eq)]
enum Entry {
    /// A regular file, compared by its bytes and permission bits.
    File,
    /// A symbolic link, compared by its target and never followed.
    Link(PathBuf),
}

/// Makes `dest` hold exactly the `names` (relative to `source`) that are
/// regular files or symbolic links there, and the directories leading to
/// them. A name that is missing or anything else in `source` (a directory,
/// a socket) is left out, as a fresh copy would leave it out.
///
/// An entry of `dest` that is already the same kind with the same bytes and
/// permission bits (a file) or the same target (a link) is not touched, so it
/// keeps its modification time. Any other wanted entry is removed and written
/// anew, so it is newer than any earlier build; a link in `dest` is unlinked
/// first, never written through. Everything else under `dest` is removed,
/// with no symbolic link in `dest` followed, and no directory is left without
/// a wanted entry in it.
///
/// # Panics
///
/// If a name is not a plain relative path (only normal components), or a
/// file system call fails.
pub fn mirror_files(source: &Path, names: &[PathBuf], dest: &Path) {
    let mut wanted = BTreeMap::new();
    for name in names {
        assert!(
            name.components().all(|c| matches!(c, Component::Normal(_))),
            "not a plain relative path: {}",
            name.display()
        );
        let from = source.join(name);
        let Ok(meta) = from.symlink_metadata() else {
            continue;
        };
        if meta.is_symlink() {
            wanted.insert(name.clone(), Entry::Link(read_link(&from)));
        } else if meta.is_file() {
            wanted.insert(name.clone(), Entry::File);
        }
    }
    let dirs: BTreeSet<PathBuf> = wanted
        .keys()
        .flat_map(|name| name.ancestors().skip(1))
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .collect();
    std::fs::create_dir_all(dest)
        .unwrap_or_else(|e| panic!("cannot create {}: {e}", dest.display()));
    // First remove what no wanted entry may stand on, so a file that became
    // a directory (or the reverse) is out of the way before anything is written.
    prune(dest, Path::new(""), &wanted, &dirs);
    for (name, entry) in &wanted {
        let from = source.join(name);
        let to = dest.join(name);
        let current = to.symlink_metadata().ok();
        let same = current.as_ref().is_some_and(|meta| match entry {
            Entry::Link(target) => meta.is_symlink() && read_link(&to) == *target,
            Entry::File => meta.is_file() && same_file(&from, &to, meta),
        });
        if same {
            continue;
        }
        if current.is_some() {
            std::fs::remove_file(&to)
                .unwrap_or_else(|e| panic!("cannot remove {}: {e}", to.display()));
        }
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)
                .unwrap_or_else(|e| panic!("cannot create {}: {e}", parent.display()));
        }
        match entry {
            Entry::Link(target) => std::os::unix::fs::symlink(target, &to),
            Entry::File => std::fs::copy(&from, &to).map(drop),
        }
        .unwrap_or_else(|e| panic!("cannot write {}: {e}", to.display()));
    }
}

/// Removes every entry under `dir` (named `rel` from the mirror's root) that
/// is neither a wanted file or link nor a directory leading to one. A wanted
/// name of the wrong kind is left for the writer to replace.
fn prune(dir: &Path, rel: &Path, wanted: &BTreeMap<PathBuf, Entry>, dirs: &BTreeSet<PathBuf>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|e| panic!("cannot list {}: {e}", dir.display()));
    for entry in entries {
        let path = entry
            .unwrap_or_else(|e| panic!("cannot list {}: {e}", dir.display()))
            .path();
        let name = rel.join(path.file_name().expect("a directory entry has a name"));
        let meta = path
            .symlink_metadata()
            .unwrap_or_else(|e| panic!("cannot inspect {}: {e}", path.display()));
        let removed = if meta.is_dir() {
            if dirs.contains(&name) {
                prune(&path, &name, wanted, dirs);
                continue;
            }
            std::fs::remove_dir_all(&path)
        } else if wanted.contains_key(&name) {
            continue;
        } else {
            std::fs::remove_file(&path)
        };
        removed.unwrap_or_else(|e| panic!("cannot remove {}: {e}", path.display()));
    }
}

/// Whether the regular file `to` (whose metadata is `meta`) has the bytes and
/// permission bits of the regular file `from`.
fn same_file(from: &Path, to: &Path, meta: &std::fs::Metadata) -> bool {
    let source = from
        .metadata()
        .unwrap_or_else(|e| panic!("cannot inspect {}: {e}", from.display()));
    source.len() == meta.len()
        && source.permissions().mode() & 0o7777 == meta.permissions().mode() & 0o7777
        && read(from) == read(to)
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

fn read_link(path: &Path) -> PathBuf {
    std::fs::read_link(path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}
