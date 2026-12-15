//! Safe run-root release and removal: only removes entries a run root owns,
//! never follows symbolic links, and unlocks read-only directories without
//! mutating file permissions (preserving hard-linked pack file modes).

use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use super::{RUN_ROOT_PACK, RUN_ROOT_RECORD, RunRootError, RunRootRecord, library_path};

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
    fn read(root: &Path) -> Result<(Self, Vec<u8>), RunRootError> {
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
        Ok((marker, bytes))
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
    // A trailing separator or "/." forces lstat to follow a final
    // symlink. Strip those spellings before inspecting the managed entry.
    if root.file_name().is_none()
        || root
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(not_a_run_root(root));
    }
    let normalized = root.components().collect::<std::path::PathBuf>();
    let root = normalized.as_path();
    let root_meta = fs::symlink_metadata(root).map_err(|_| not_a_run_root(root))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(not_a_run_root(root));
    }

    let record_path = root.join(RUN_ROOT_RECORD);
    let record_meta = fs::symlink_metadata(&record_path).map_err(|_| not_a_run_root(root))?;
    if record_meta.file_type().is_symlink() || !record_meta.is_file() {
        return Err(not_a_run_root(root));
    }

    let (marker, record_bytes) = Marker::read(root)?;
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
            remove_owned_file(&path)?;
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
            let _ = restore_record_bytes(&record_path, &record_bytes);
            return Err(RunRootError(format!(
                "{} gained files while being removed: {error}",
                root.display()
            )));
        }
    }
    Ok(())
}

fn restore_record_bytes(record_path: &Path, bytes: &[u8]) -> Result<(), RunRootError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(record_path)
        .map_err(|error| {
            RunRootError(format!("cannot restore {}: {error}", record_path.display()))
        })?;
    file.write_all(bytes).map_err(|error| {
        let _ = fs::remove_file(record_path);
        RunRootError(format!("cannot restore {}: {error}", record_path.display()))
    })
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
        return remove_owned_file(dir);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_root::{BuildProfile, LibraryCopy};

    #[test]
    fn restore_record_bytes_preserves_narrow_complete_ownership_and_refuses_clobber() {
        let scratch = psiv_testkit::scratch_dir("rr-cleanup-restore");
        let root = fs::canonicalize(scratch.path()).expect("canonicalize scratch");
        let record_path = root.join(RUN_ROOT_RECORD);
        let complete = RunRootRecord {
            root: root.clone(),
            profile: BuildProfile::Debug,
            projects: vec![root.join("godot")],
            library: library_path(&root, BuildProfile::Debug),
            library_source: root.join("source/lib.so"),
            library_copy: LibraryCopy::Copy,
            library_sha256: "0".repeat(64),
            pack: None,
            pack_target: None,
            pack_copy: None,
            pack_sha256: None,
            created_s: 1.0,
        };
        let bytes = serde_json::to_vec_pretty(&complete).expect("serialize complete record");
        fs::write(&record_path, &bytes).expect("write record");

        let (marker, read_bytes) = Marker::read(&root).expect("read complete record");
        assert!(!marker.owns(RUN_ROOT_PACK));
        assert!(!marker.owns("godot-1"));

        fs::remove_file(&record_path).expect("remove record before simulated rmdir rollback");
        restore_record_bytes(&record_path, &read_bytes).expect("restore original record bytes");

        let (restored, _) = Marker::read(&root).expect("re-read restored record");
        assert!(!restored.owns(RUN_ROOT_PACK));
        assert!(!restored.owns("godot-1"));

        #[cfg(unix)]
        {
            let linked_root = root.join("other");
            fs::create_dir(&linked_root).expect("create other dir");
            let linked_record = linked_root.join(RUN_ROOT_RECORD);
            let outside = root.join("outside-target");
            std::os::unix::fs::symlink(&outside, &linked_record).expect("create symlink");
            assert!(restore_record_bytes(&linked_record, &read_bytes).is_err());
            assert!(!outside.exists(), "must not follow existing symlink");
        }
    }
}
