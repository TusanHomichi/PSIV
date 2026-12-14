//! Safe run-root release and removal: only removes entries a run root owns,
//! never follows symbolic links, and unlocks read-only directories without
//! mutating file permissions (preserving hard-linked pack file modes).

use std::ffi::OsStr;
use std::fs;
use std::path::Path;

use super::{
    RUN_ROOT_PACK, RUN_ROOT_RECORD, RunRootError, RunRootRecord, library_path,
    write_incomplete_record,
};

fn not_a_run_root(root: &Path) -> RunRootError {
    RunRootError(format!(
        "{} is not a run root (no valid {RUN_ROOT_RECORD}); not removing it",
        root.display()
    ))
}

/// A marker from a different run, or just an empty file with the right
/// name, must never authorize removing another project's source tree.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Marker {
    Complete(Box<RunRootRecord>),
    Building(Incomplete),
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Incomplete {
    root: std::path::PathBuf,
    incomplete: bool,
}

impl Marker {
    fn read(root: &Path) -> Result<Self, RunRootError> {
        let bytes = fs::read(root.join(RUN_ROOT_RECORD)).map_err(|_| not_a_run_root(root))?;
        let marker: Self = serde_json::from_slice(&bytes).map_err(|_| not_a_run_root(root))?;
        let recorded = match &marker {
            Self::Building(incomplete) if incomplete.incomplete => &incomplete.root,
            Self::Building(_) => return Err(not_a_run_root(root)),
            Self::Complete(run) => {
                if run.projects.is_empty()
                    || run.library != library_path(&run.root, run.profile)
                    || run
                        .projects
                        .iter()
                        .enumerate()
                        .any(|(i, path)| *path != run.root.join(super::project_name(i)))
                    || run
                        .pack
                        .as_ref()
                        .is_some_and(|path| *path != run.root.join(RUN_ROOT_PACK))
                {
                    return Err(not_a_run_root(root));
                }
                &run.root
            }
        };
        let physical = |path: &Path| fs::canonicalize(path).map_err(|_| not_a_run_root(root));
        if physical(recorded)? != physical(root)? {
            return Err(not_a_run_root(root));
        }
        Ok(marker)
    }

    fn owns(&self, name: &str) -> bool {
        match name {
            "rust" | "godot" => true,
            RUN_ROOT_PACK => match self {
                Self::Building(_) => true,
                Self::Complete(run) => run.pack.is_some(),
            },
            _ => name
                .strip_prefix("godot-")
                .and_then(|n| n.parse::<usize>().ok())
                .is_some_and(|index| {
                    index > 0
                        && name == super::project_name(index)
                        && match self {
                            Self::Building(_) => true,
                            Self::Complete(run) => index < run.projects.len(),
                        }
                }),
        }
    }
}

/// Remove what `create_run_root` made at `root`: the projects, library
/// snapshot, and pack link/copy, and (unless `keep_record`) `run-root.json`
/// and the directory itself.
///
/// Refuses directories without a regular `run-root.json` file or symbolic-link
/// roots. Leaves any foreign files and `run-root.json` intact when foreign
/// entries are present.
pub fn remove_run_root(root: &Path, keep_record: bool) -> Result<(), RunRootError> {
    let root_meta = fs::symlink_metadata(root).map_err(|_| not_a_run_root(root))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(not_a_run_root(root));
    }

    let record_path = root.join(RUN_ROOT_RECORD);
    let record_meta = fs::symlink_metadata(&record_path).map_err(|_| not_a_run_root(root))?;
    if record_meta.file_type().is_symlink() || !record_meta.is_file() {
        return Err(not_a_run_root(root));
    }

    let marker = Marker::read(root)?;
    let entries = fs::read_dir(root)
        .map_err(|error| RunRootError(format!("cannot list {}: {error}", root.display())))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| RunRootError(format!("cannot read {}: {error}", root.display())))?;
        let name = entry.file_name();
        if !name.to_str().is_some_and(|name| marker.owns(name)) {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|error| RunRootError(format!("cannot inspect {}: {error}", path.display())))?;
        if meta.file_type().is_symlink() {
            remove_symlink(&path)?;
        } else if meta.is_dir() {
            remove_owned_tree(&path)?;
        } else {
            fs::remove_file(&path).map_err(|error| {
                RunRootError(format!("cannot remove {}: {error}", path.display()))
            })?;
        }
    }

    if !keep_record {
        let mut left = Vec::new();
        let remaining = fs::read_dir(root)
            .map_err(|error| RunRootError(format!("cannot list {}: {error}", root.display())))?;
        for entry in remaining {
            let entry = entry.map_err(|error| {
                RunRootError(format!("cannot read {}: {error}", root.display()))
            })?;
            let name = entry.file_name();
            if name.as_os_str() != OsStr::new(RUN_ROOT_RECORD) {
                left.push(name.to_string_lossy().into_owned());
            }
        }
        left.sort();
        if !left.is_empty() {
            return Err(RunRootError(format!(
                "{} holds files a run root does not make ({}); removed the run root's own, left those and its record",
                root.display(),
                left.join(", ")
            )));
        }
        fs::remove_file(&record_path).map_err(|error| {
            RunRootError(format!("cannot remove {}: {error}", record_path.display()))
        })?;
        if let Err(error) = fs::remove_dir(root) {
            let _ = write_incomplete_record(root);
            return Err(RunRootError(format!(
                "{} gained files while being removed: {error}",
                root.display()
            )));
        }
    }
    Ok(())
}

/// Recursively remove a directory tree owned by the run root without following
/// any symbolic links and without changing regular file permissions.
pub(crate) fn remove_owned_tree(dir: &Path) -> Result<(), RunRootError> {
    let meta = fs::symlink_metadata(dir)
        .map_err(|error| RunRootError(format!("cannot inspect {}: {error}", dir.display())))?;
    if meta.file_type().is_symlink() {
        return remove_symlink(dir);
    }
    if !meta.is_dir() {
        return fs::remove_file(dir)
            .map_err(|error| RunRootError(format!("cannot remove {}: {error}", dir.display())));
    }
    ensure_dir_writable(dir, &meta)?;
    let entries = fs::read_dir(dir)
        .map_err(|error| RunRootError(format!("cannot list {}: {error}", dir.display())))?;
    for entry in entries {
        let entry = entry
            .map_err(|error| RunRootError(format!("cannot read {}: {error}", dir.display())))?;
        let child = entry.path();
        let child_meta = fs::symlink_metadata(&child).map_err(|error| {
            RunRootError(format!("cannot inspect {}: {error}", child.display()))
        })?;
        if child_meta.file_type().is_symlink() {
            remove_symlink(&child)?;
        } else if child_meta.is_dir() {
            remove_owned_tree(&child)?;
        } else {
            remove_owned_file(&child)?;
        }
    }
    fs::remove_dir(dir)
        .map_err(|error| RunRootError(format!("cannot remove {}: {error}", dir.display())))
}

#[cfg(unix)]
fn ensure_dir_writable(dir: &Path, meta: &fs::Metadata) -> Result<(), RunRootError> {
    use std::os::unix::fs::PermissionsExt;
    let mode = meta.permissions().mode();
    if (mode & 0o700) != 0o700 {
        fs::set_permissions(dir, fs::Permissions::from_mode(mode | 0o700)).map_err(|error| {
            RunRootError(format!("cannot make {} writable: {error}", dir.display()))
        })?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn ensure_dir_writable(dir: &Path, meta: &fs::Metadata) -> Result<(), RunRootError> {
    let mut permissions = meta.permissions();
    if permissions.readonly() {
        permissions.set_readonly(false);
        fs::set_permissions(dir, permissions).map_err(|error| {
            RunRootError(format!("cannot make {} writable: {error}", dir.display()))
        })?;
    }
    Ok(())
}

#[cfg(unix)]
fn remove_owned_file(path: &Path) -> Result<(), RunRootError> {
    fs::remove_file(path)
        .map_err(|error| RunRootError(format!("cannot remove {}: {error}", path.display())))
}

#[cfg(not(unix))]
fn remove_owned_file(path: &Path) -> Result<(), RunRootError> {
    if let Err(error) = fs::remove_file(path) {
        if let Ok(meta) = fs::symlink_metadata(path) {
            let mut perms = meta.permissions();
            if perms.readonly() {
                perms.set_readonly(false);
                let _ = fs::set_permissions(path, perms);
                return fs::remove_file(path).map_err(|retry| {
                    RunRootError(format!("cannot remove {}: {retry}", path.display()))
                });
            }
        }
        return Err(RunRootError(format!(
            "cannot remove {}: {error}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
fn remove_symlink(path: &Path) -> Result<(), RunRootError> {
    fs::remove_file(path)
        .map_err(|error| RunRootError(format!("cannot unlink {}: {error}", path.display())))
}

#[cfg(windows)]
fn remove_symlink(path: &Path) -> Result<(), RunRootError> {
    fs::remove_file(path)
        .or_else(|_| fs::remove_dir(path))
        .map_err(|error| RunRootError(format!("cannot unlink {}: {error}", path.display())))
}
